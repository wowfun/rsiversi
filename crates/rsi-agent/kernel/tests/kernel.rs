#![allow(clippy::too_many_lines)]
use async_trait::async_trait;
use futures_util::StreamExt as _;
use rsi_agent_composition_protocol::{
    AgentComposition, AgentCompositionContract, AgentCompositionError, AgentCompositionPin,
    AgentSessionDraft, PreparedFreshSession,
};
use rsi_agent_kernel::{
    AgentKernel, Clock, DEFAULT_MAXIMUM_ACTIVE_OBSERVERS, KernelFactory, KernelLimits,
    MAXIMUM_ACTIVE_SESSIONS,
};
use rsi_agent_session_protocol::{
    ActivationId, AgentControlRecordBody, AgentMessage, AgentMessageContent, AgentMessageSource,
    AgentPath, AgentPresetId, EffectId, EffectKind, ForkTurnSelection, FrozenAgentSettings,
    MAXIMUM_AGENT_DIAGNOSTIC_BYTES, MAXIMUM_FACTS_PER_READ, MAXIMUM_SESSION_FACT_BYTES,
    MAXIMUM_TURN_TEXT_BYTES, MessageId, MessageOptions, MessageTarget, SessionFact,
    SessionFactBody, SessionHeader, SessionId, StepId, TurnId, TurnOutcome, WaitResumeCause,
};
use rsi_agent_store_protocol::{
    AppendBatch, AppendCommit, CasObjectRef, MailboxRead, SessionStore, StoreActivationPhase,
    StoreError, StoreFactPage, StoreOpenTurnPage, StoreSessionPage, StoreTurnBoundary,
    StoreTurnFactPage, StoreWaitingActivationPage, StoredContextCheckpoint, WriteContextCheckpoint,
};
use rsi_agent_testkit::{MemoryStore, MemoryStoreFactory};
use rsi_agent_turn_protocol::{
    AgentWaitResult, CancelTarget, ClaimMessage, ContextCheckpoint, MessageState,
    ObservationCursor, PublishAttempt, SendAgentMessage, SessionObservation, SpawnAgentRequest,
    SubmitMessage, SubmitSession, SubmitTurn, TurnClaimIssuer, TurnError, TurnExecution,
    TurnFinalizationContext, TurnFinalizationError, TurnFinalizationReport, TurnFinalizer,
    TurnService, TurnUpdate,
};
use rsi_ai_protocol::{
    AiCapability, ContentDelta, ContentStart, LanguageEvent, ModelRef, PreparedCallSnapshot,
    RetryPolicy,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, ResolvedFactory, Runtime,
    UpdateMode,
};
use rsi_sandbox::SandboxMode;
use rsi_tools_protocol::{
    PreparedToolCall, RetainedToolResult, ToolDefinition, ToolError, ToolResultIdentity,
    ToolRuntime,
};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

trait PublishedBatch {
    fn published(self) -> Vec<Arc<SessionFact>>;
}

impl PublishedBatch for PublishAttempt {
    fn published(self) -> Vec<Arc<SessionFact>> {
        match self {
            PublishAttempt::Published(facts) => facts.into_facts(),
            PublishAttempt::FlushRequired { .. } => panic!("expected published Facts"),
        }
    }
}

#[derive(Debug)]
struct FixedClock;

impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        42
    }
}

#[derive(Debug)]
enum WaitResumeFault {
    MissingActivation,
    Read(StoreError),
    Commit(StoreError),
}

type ProgramReadBarrier = (
    SessionId,
    rsi_agent_session_protocol::ProgramRunId,
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);
#[derive(Debug)]
struct MailboxProbe {
    reads: Mutex<std::collections::BTreeMap<SessionId, usize>>,
    selections: Mutex<std::collections::BTreeMap<SessionId, usize>>,
    claim_selections: AtomicUsize,
    claim_references: AtomicBool,
    prefix_limit: AtomicUsize,
}

impl Default for MailboxProbe {
    fn default() -> Self {
        Self {
            reads: Mutex::default(),
            selections: Mutex::default(),
            claim_selections: AtomicUsize::new(0),
            claim_references: AtomicBool::new(false),
            prefix_limit: AtomicUsize::new(usize::MAX),
        }
    }
}

#[derive(Debug)]
struct FactReadRaceStore {
    inner: Arc<dyn SessionStore>,
    pause_reply_for: Mutex<Option<SessionId>>,
    fail_reply_read: AtomicBool,
    reply_pages: AtomicUsize,
    reply_page_limit: AtomicUsize,
    reply_read_entered: Notify,
    release_reply_read: Notify,
    stale_domain_read: AtomicBool,
    projection_reads: AtomicUsize,
    domain_admission_reads: AtomicUsize,
    selected_domain_reads: AtomicUsize,
    watermark_reads: tokio::sync::Semaphore,
    pause_domain_read: AtomicBool,
    domain_read_entered: Notify,
    release_domain_read: Notify,
    preparation_gate: Mutex<Option<Arc<mutations::GatedPreparation>>>,
    block_header_reads: AtomicBool,
    blocked_header_session: Mutex<Option<SessionId>>,
    header_read_attempts: AtomicUsize,
    release_header_reads: Notify,
    pause_read: AtomicBool,
    read_attempts: AtomicUsize,
    control_read_attempts: AtomicUsize,
    control_read_error: Mutex<Option<StoreError>>,
    count_control_reads_for: Mutex<Option<SessionId>>,
    subtree_reads: Mutex<std::collections::BTreeMap<SessionId, usize>>,
    mailbox_summary_reads: Mutex<std::collections::BTreeMap<SessionId, usize>>,
    mailbox: MailboxProbe,
    inbox_control_reads: AtomicUsize,
    read_captured: Notify,
    release_read: Notify,
    read_error: Mutex<Option<String>>,
    refuse_fact_page_once: AtomicBool,
    refuse_control_page_once: AtomicBool,
    fact_page_override: Mutex<Option<StoreFactPage>>,
    control_page_override: Mutex<Option<rsi_agent_store_protocol::StoreControlPage>>,
    fail_agent_creation_after_apply: AtomicBool,
    fail_program_after_apply: AtomicBool,
    fail_inbox_stop_before_apply: AtomicBool,
    fail_inbox_stop_after_apply: AtomicBool,
    panic_program_after_apply: AtomicBool,
    program_read_fault: Mutex<
        Option<(
            SessionId,
            rsi_agent_session_protocol::ProgramRunId,
            std::num::NonZeroUsize,
            StoreError,
        )>,
    >,
    watermark_read_fault: Mutex<Option<(SessionId, StoreError)>>,
    program_read_barrier: Mutex<Option<ProgramReadBarrier>>,
    program_history_override: Mutex<Option<rsi_agent_store_protocol::StoreProgramHistoryPage>>,
    program_records_materialized: AtomicUsize,
    program_record_reads: AtomicUsize,
    cas_writes: AtomicUsize,
    missing_cas: Mutex<Option<String>>,
    fail_domain_after_apply: AtomicBool,
    commit_admission_refusal: Mutex<Option<StoreError>>,
    reject_quiescent_commit: AtomicBool,
    fail_terminal_after_apply: AtomicBool,
    fail_terminal_lookup_after_apply: AtomicBool,
    terminal_lookup_fails: AtomicBool,
    boundary_read_refusal: Mutex<Option<(SessionId, StoreError)>>,
    fail_domain_lookup_after_apply: AtomicBool,
    domain_lookup_fails: AtomicBool,
    fail_append_creation_after_apply: AtomicBool,
    pause_open_turn_read: AtomicBool,
    open_turn_read_attempts: AtomicUsize,
    open_turn_read_captured: Notify,
    release_open_turn_read: Notify,
    block_turn_boundary_reads: AtomicBool,
    turn_boundary_read_attempts: AtomicUsize,
    turn_boundary_read_started: Notify,
    release_turn_boundary_read: Notify,
    append_attempts: AtomicUsize,
    pause_append_at: AtomicUsize,
    append_blocked: Notify,
    release_append: Notify,
    pause_agent_commit_before_apply: AtomicBool,
    agent_commit_before_apply: Notify,
    release_agent_commit_before_apply: Notify,
    pause_agent_commit_after_apply: AtomicBool,
    agent_commit_applied: Notify,
    release_agent_commit: Notify,
    pause_descendant_snapshot_at: AtomicUsize,
    descendant_snapshot_reads: AtomicUsize,
    descendant_snapshot_blocked: Notify,
    release_descendant_snapshot: Notify,
    permanent_append_failure_for: Mutex<Option<SessionId>>,
    fail_checkpoint_write: AtomicBool,
    corrupt_next_ready_target: AtomicBool,
    fail_ready_roots: AtomicBool,
    fail_later_ready_pages: AtomicBool,
    later_ready_page_reads: AtomicUsize,
    ready_page_limit: AtomicUsize,
    fail_wait_resumes: AtomicUsize,
    wait_resume_fault: Mutex<Option<WaitResumeFault>>,
    wait_resume_attempts: AtomicUsize,
    fail_wait_resume_after_apply: AtomicBool,
    fail_wait_park_after_apply: AtomicBool,
    fail_waiting_pages: AtomicBool,
    waiting_page_reads: AtomicUsize,
    failed_subtree: Mutex<Option<SessionId>>,
    failed_validation: Mutex<Option<SessionId>>,
    active_recheck_mismatches: Mutex<Option<(SessionId, usize, bool)>>,
}

impl FactReadRaceStore {
    fn new(inner: Arc<dyn SessionStore>) -> Self {
        Self {
            inner,
            pause_reply_for: Mutex::new(None),
            fail_reply_read: AtomicBool::new(false),
            reply_pages: AtomicUsize::new(0),
            reply_page_limit: AtomicUsize::new(usize::MAX),
            reply_read_entered: Notify::new(),
            release_reply_read: Notify::new(),
            stale_domain_read: AtomicBool::new(false),
            projection_reads: AtomicUsize::new(0),
            domain_admission_reads: AtomicUsize::new(0),
            selected_domain_reads: AtomicUsize::new(0),
            watermark_reads: tokio::sync::Semaphore::new(0),
            pause_domain_read: AtomicBool::new(false),
            domain_read_entered: Notify::new(),
            release_domain_read: Notify::new(),
            preparation_gate: Mutex::new(None),
            block_header_reads: AtomicBool::new(false),
            blocked_header_session: Mutex::new(None),
            header_read_attempts: AtomicUsize::new(0),
            release_header_reads: Notify::new(),
            pause_read: AtomicBool::new(false),
            read_attempts: AtomicUsize::new(0),
            control_read_attempts: AtomicUsize::new(0),
            control_read_error: Mutex::new(None),
            count_control_reads_for: Mutex::new(None),
            subtree_reads: Mutex::default(),
            mailbox_summary_reads: Mutex::default(),
            mailbox: MailboxProbe::default(),
            inbox_control_reads: AtomicUsize::new(0),
            read_captured: Notify::new(),
            release_read: Notify::new(),
            read_error: Mutex::new(None),
            refuse_fact_page_once: AtomicBool::new(false),
            refuse_control_page_once: AtomicBool::new(false),
            fact_page_override: Mutex::new(None),
            control_page_override: Mutex::new(None),
            fail_agent_creation_after_apply: AtomicBool::new(false),
            fail_program_after_apply: AtomicBool::new(false),
            fail_inbox_stop_before_apply: AtomicBool::new(false),
            fail_inbox_stop_after_apply: AtomicBool::new(false),
            panic_program_after_apply: AtomicBool::new(false),
            program_read_fault: Mutex::new(None),
            watermark_read_fault: Mutex::new(None),
            program_read_barrier: Mutex::new(None),
            program_history_override: Mutex::new(None),
            program_records_materialized: AtomicUsize::new(0),
            program_record_reads: AtomicUsize::new(0),
            cas_writes: AtomicUsize::new(0),
            missing_cas: Mutex::new(None),
            fail_domain_after_apply: AtomicBool::new(false),
            commit_admission_refusal: Mutex::new(None),
            reject_quiescent_commit: AtomicBool::new(false),
            fail_terminal_after_apply: AtomicBool::new(false),
            fail_terminal_lookup_after_apply: AtomicBool::new(false),
            terminal_lookup_fails: AtomicBool::new(false),
            boundary_read_refusal: Mutex::new(None),
            fail_domain_lookup_after_apply: AtomicBool::new(false),
            domain_lookup_fails: AtomicBool::new(false),
            fail_append_creation_after_apply: AtomicBool::new(false),
            pause_open_turn_read: AtomicBool::new(false),
            open_turn_read_attempts: AtomicUsize::new(0),
            open_turn_read_captured: Notify::new(),
            release_open_turn_read: Notify::new(),
            block_turn_boundary_reads: AtomicBool::new(false),
            turn_boundary_read_attempts: AtomicUsize::new(0),
            turn_boundary_read_started: Notify::new(),
            release_turn_boundary_read: Notify::new(),
            append_attempts: AtomicUsize::new(0),
            pause_append_at: AtomicUsize::new(0),
            append_blocked: Notify::new(),
            release_append: Notify::new(),
            pause_agent_commit_before_apply: AtomicBool::new(false),
            agent_commit_before_apply: Notify::new(),
            release_agent_commit_before_apply: Notify::new(),
            pause_agent_commit_after_apply: AtomicBool::new(false),
            agent_commit_applied: Notify::new(),
            release_agent_commit: Notify::new(),
            pause_descendant_snapshot_at: AtomicUsize::new(0),
            descendant_snapshot_reads: AtomicUsize::new(0),
            descendant_snapshot_blocked: Notify::new(),
            release_descendant_snapshot: Notify::new(),
            permanent_append_failure_for: Mutex::new(None),
            fail_checkpoint_write: AtomicBool::new(false),
            corrupt_next_ready_target: AtomicBool::new(false),
            fail_ready_roots: AtomicBool::new(false),
            fail_later_ready_pages: AtomicBool::new(false),
            later_ready_page_reads: AtomicUsize::new(0),
            ready_page_limit: AtomicUsize::new(usize::MAX),
            fail_wait_resumes: AtomicUsize::new(0),
            wait_resume_fault: Mutex::new(None),
            wait_resume_attempts: AtomicUsize::new(0),
            fail_wait_resume_after_apply: AtomicBool::new(false),
            fail_wait_park_after_apply: AtomicBool::new(false),
            fail_waiting_pages: AtomicBool::new(false),
            waiting_page_reads: AtomicUsize::new(0),
            failed_subtree: Mutex::new(None),
            failed_validation: Mutex::new(None),
            active_recheck_mismatches: Mutex::new(None),
        }
    }

    fn block_header_reads(&self) {
        self.block_header_reads.store(true, Ordering::Release);
    }

    fn corrupt_next_ready_target(&self) {
        self.corrupt_next_ready_target
            .store(true, Ordering::Release);
    }

    fn mismatch_active_rechecks(&self, session_id: SessionId, count: usize) {
        *self
            .active_recheck_mismatches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((session_id, count, false));
    }

    fn pause_second_next_descendant_snapshot(&self) {
        self.pause_descendant_snapshot_at.store(
            self.descendant_snapshot_reads
                .load(Ordering::Acquire)
                .saturating_add(2),
            Ordering::Release,
        );
    }

    fn pause_next_descendant_snapshot(&self) {
        self.pause_descendant_snapshot_at.store(
            self.descendant_snapshot_reads
                .load(Ordering::Acquire)
                .saturating_add(1),
            Ordering::Release,
        );
    }

    async fn wait_for_descendant_snapshot_pause(&self) {
        self.descendant_snapshot_blocked.notified().await;
    }

    fn release_descendant_snapshot(&self) {
        self.release_descendant_snapshot.notify_waiters();
    }

    fn block_header_reads_for(&self, session_id: SessionId) {
        *self
            .blocked_header_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session_id);
        self.block_header_reads.store(true, Ordering::Release);
    }

    fn header_read_attempts(&self) -> usize {
        self.header_read_attempts.load(Ordering::Acquire)
    }

    fn reset_header_read_attempts(&self) {
        self.header_read_attempts.store(0, Ordering::Release);
    }

    fn release_blocked_header_reads(&self) {
        self.block_header_reads.store(false, Ordering::Release);
        self.blocked_header_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.release_header_reads.notify_waiters();
    }

    fn pause_next_read(&self) {
        self.pause_read.store(true, Ordering::Release);
    }

    fn reset_read_attempts(&self) {
        self.read_attempts.store(0, Ordering::Release);
    }

    fn read_attempts(&self) -> usize {
        self.read_attempts.load(Ordering::Acquire)
    }

    fn pause_next_open_turn_read(&self) {
        self.pause_open_turn_read.store(true, Ordering::Release);
    }

    fn reset_open_turn_read_attempts(&self) {
        self.open_turn_read_attempts.store(0, Ordering::Release);
    }

    fn open_turn_read_attempts(&self) -> usize {
        self.open_turn_read_attempts.load(Ordering::Acquire)
    }

    async fn wait_until_open_turn_read_is_captured(&self) {
        self.open_turn_read_captured.notified().await;
    }

    fn release_captured_open_turn_read(&self) {
        self.release_open_turn_read.notify_one();
    }

    async fn wait_until_read_is_captured(&self) {
        self.read_captured.notified().await;
    }

    fn release_captured_read(&self) {
        self.release_read.notify_one();
    }

    fn fail_next_read(&self, message: String) {
        *self
            .read_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(message);
    }

    fn pause_second_following_append(&self) {
        let attempt = self.append_attempts.load(Ordering::Acquire) + 2;
        self.pause_append_at.store(attempt, Ordering::Release);
    }

    fn pause_next_append(&self) {
        let attempt = self.append_attempts.load(Ordering::Acquire) + 1;
        self.pause_append_at.store(attempt, Ordering::Release);
    }

    async fn before_fact_append(
        &self,
        session: &SessionId,
    ) -> rsi_agent_store_protocol::Result<()> {
        let attempt = self.append_attempts.fetch_add(1, Ordering::AcqRel) + 1;
        if self.pause_append_at.load(Ordering::Acquire) == attempt {
            self.append_blocked.notify_one();
            self.release_append.notified().await;
        }
        if self.permanent_append_failure_for.lock().unwrap().as_ref() == Some(session) {
            return Err(StoreError::Invalid(
                "injected permanent append failure".into(),
            ));
        }
        Ok(())
    }

    async fn wait_until_append_is_blocked(&self) {
        self.append_blocked.notified().await;
    }

    fn release_blocked_append(&self) {
        self.release_append.notify_one();
    }

    fn pause_next_agent_commit_before_apply(&self) {
        self.pause_agent_commit_before_apply
            .store(true, Ordering::Release);
    }

    async fn wait_until_agent_commit_is_before_apply(&self) {
        self.agent_commit_before_apply.notified().await;
    }

    fn release_agent_commit_before_apply(&self) {
        self.release_agent_commit_before_apply.notify_one();
    }

    fn pause_next_agent_commit_after_apply(&self) {
        self.pause_agent_commit_after_apply
            .store(true, Ordering::Release);
    }

    async fn wait_until_agent_commit_is_applied(&self) {
        self.agent_commit_applied.notified().await;
    }

    fn release_applied_agent_commit(&self) {
        self.release_agent_commit.notify_one();
    }

    fn fail_appends_for(&self, session_id: SessionId) {
        *self
            .permanent_append_failure_for
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session_id);
    }

    fn fail_next_checkpoint_write(&self) {
        self.fail_checkpoint_write.store(true, Ordering::Release);
    }

    fn block_turn_boundary_reads(&self) {
        self.block_turn_boundary_reads
            .store(true, Ordering::Release);
    }

    async fn wait_for_turn_boundary_attempts(&self, expected: usize) {
        while self.turn_boundary_read_attempts.load(Ordering::Acquire) < expected {
            self.turn_boundary_read_started.notified().await;
        }
    }

    fn turn_boundary_read_attempts(&self) -> usize {
        self.turn_boundary_read_attempts.load(Ordering::Acquire)
    }

    fn release_one_turn_boundary_read(&self) {
        self.release_turn_boundary_read.notify_one();
    }
}

#[async_trait]
impl SessionStore for FactReadRaceStore {
    async fn read_message_feedback(
        &self,
        id: &SessionId,
        message: std::num::NonZeroU64,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreMessageFeedback> {
        self.inner.read_message_feedback(id, message).await
    }
    async fn read_domain_admission(
        &self,
        id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreDomainAdmissionSnapshot>
    {
        self.domain_admission_reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read_domain_admission(id).await
    }

    async fn session_summary(
        &self,
        session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreRecentSession> {
        let result = self.inner.session_summary(session_id).await;
        self.watermark_reads.add_permits(1);
        result
    }
    async fn session_access(
        &self,
        sessions: &[SessionId],
    ) -> rsi_agent_store_protocol::Result<
        Vec<rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreSessionAccess>>,
    > {
        self.inner.session_access(sessions).await
    }

    async fn session_activity_cuts(
        &self,
        sessions: &[SessionId],
    ) -> rsi_agent_store_protocol::Result<
        Vec<rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreActivityCut>>,
    > {
        self.inner.session_activity_cuts(sessions).await
    }

    async fn session_activity_summaries(
        &self,
        sessions: &[SessionId],
    ) -> rsi_agent_store_protocol::Result<Vec<Option<rsi_agent_store_protocol::StoreActivityRow>>>
    {
        self.inner.session_activity_summaries(sessions).await
    }

    async fn list_session_activity(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        scope: rsi_agent_store_protocol::ActivityScope<'_>,
        after: Option<&rsi_agent_store_protocol::StoreActivityCursor>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreActivityPage> {
        self.inner
            .list_session_activity(locations, scope, after, limit)
            .await
    }
    async fn session_order_seed(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        coordinates: Option<&rsi_agent_session_protocol::ExecutionCoordinates>,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreOrderSeed> {
        self.inner.session_order_seed(locations, coordinates).await
    }

    async fn list_program_notices(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramNotice>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreProgramNoticePage> {
        self.inner.list_program_notices(after, limit).await
    }

    async fn read_program_records(
        &self,
        session: &SessionId,
        run: &rsi_agent_session_protocol::ProgramRunId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_store_protocol::StoreProgramRecords>>
    {
        self.inner.read_program_records(session, run).await
    }
    async fn program_run_for_creator(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_session_protocol::ProgramRunId>> {
        self.inner.program_run_for_creator(session, turn).await
    }
    async fn read_program_records_after(
        &self,
        session: &SessionId,
        run: &rsi_agent_session_protocol::ProgramRunId,
        after: u64,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_store_protocol::StoreProgramRecords>>
    {
        self.program_record_reads.fetch_add(1, Ordering::SeqCst);
        {
            let mut fault = self.program_read_fault.lock().unwrap();
            if let Some((selected_session, selected_run, remaining, _)) = fault.as_mut()
                && selected_session == session
                && selected_run == run
            {
                if let Some(next) = std::num::NonZeroUsize::new(remaining.get() - 1) {
                    *remaining = next;
                } else {
                    return Err(fault.take().unwrap().3);
                }
            }
        }
        let page = self
            .inner
            .read_program_records_after(session, run, after)
            .await?;
        let barrier = {
            let mut barrier = self.program_read_barrier.lock().unwrap();
            if barrier
                .as_ref()
                .is_some_and(|(selected_session, selected_run, _, _)| {
                    selected_session == session && selected_run == run
                })
            {
                barrier.take()
            } else {
                None
            }
        };
        if let Some((_, _, entered, release)) = barrier {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        self.program_records_materialized.fetch_add(
            page.as_ref().map_or(0, |page| page.records.len()),
            Ordering::SeqCst,
        );
        Ok(page)
    }
    async fn inspect_session(
        &self,
        session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreSessionInspection> {
        self.inner.inspect_session(session_id).await
    }
    async fn list_program_history(
        &self,
        session: &SessionId,
        seed: u64,
        before: Option<u64>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreProgramHistoryPage> {
        if let Some(page) = self.program_history_override.lock().unwrap().take() {
            return Ok(page);
        }
        self.inner
            .list_program_history(session, seed, before, limit)
            .await
    }
    async fn list_active_program_runs(
        &self,
        after: Option<&rsi_agent_store_protocol::StoreProgramCursor>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreProgramPage> {
        self.inner.list_active_program_runs(after, limit).await
    }

    async fn read_fact_suffix(
        &self,
        id: &SessionId,
        limit: usize,
        maximum_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreFactSuffix> {
        self.inner.read_fact_suffix(id, limit, maximum_bytes).await
    }

    async fn prepare_session(
        &self,
        id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::SessionValidationLease> {
        self.validate_session(id).await?;
        self.inner.prepare_session(id).await
    }
    async fn read_domain_watermarks(
        &self,
        id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreDomainWatermarks> {
        self.inner.read_domain_watermarks(id).await
    }
    async fn read_watermarks(
        &self,
        id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreSessionWatermarks> {
        {
            let mut fault = self.watermark_read_fault.lock().unwrap();
            if fault.as_ref().is_some_and(|(session, _)| session == id) {
                return Err(fault.take().unwrap().1);
            }
        }
        let result = self.inner.read_watermarks(id).await;
        self.watermark_reads.add_permits(1);
        result
    }

    async fn read_domain_states(
        &self,
        session_id: &SessionId,
        horizon: Option<u64>,
        domain: Option<&str>,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreDomainStatePage> {
        self.projection_reads.fetch_add(1, Ordering::SeqCst);
        if domain.is_some() {
            self.selected_domain_reads.fetch_add(1, Ordering::SeqCst);
        }
        if self.pause_domain_read.swap(false, Ordering::AcqRel) {
            self.domain_read_entered.notify_one();
            self.release_domain_read.notified().await;
        }
        if self.stale_domain_read.load(Ordering::Acquire) {
            return self
                .inner
                .read_domain_states(session_id, Some(1), domain)
                .await;
        }
        self.inner
            .read_domain_states(session_id, horizon, domain)
            .await
    }

    async fn read_domain_request(
        &self,
        session_id: &SessionId,
        request_id: &rsi_agent_session_protocol::DomainRequestId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_session_protocol::AgentControlRecord>>
    {
        if self.domain_lookup_fails.load(Ordering::Acquire) {
            return Err(StoreError::Io(
                "injected domain request lookup failure".into(),
            ));
        }
        self.inner.read_domain_request(session_id, request_id).await
    }
    async fn read_turn_domain_usage(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreTurnDomainUsage> {
        self.inner.read_turn_domain_usage(session_id, turn_id).await
    }
    async fn append(&self, batch: AppendBatch) -> rsi_agent_store_protocol::Result<AppendCommit> {
        self.before_fact_append(&batch.session_id).await?;
        let creates_session = batch.header.is_some();
        let result = self.inner.append(batch).await;
        if creates_session
            && result.is_ok()
            && self
                .fail_append_creation_after_apply
                .swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected lost append acknowledgement".into(),
            ));
        }
        result
    }

    #[allow(
        clippy::too_many_lines,
        reason = "Fault injection order must surround one authoritative Store apply."
    )]
    async fn commit_agent(
        &self,
        commit: rsi_agent_store_protocol::AtomicAgentCommit,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::AtomicAgentCommitResult> {
        if self.mailbox.claim_references.load(Ordering::Relaxed) {
            assert!(
                commit
                    .sessions
                    .iter()
                    .flat_map(|append| &append.facts)
                    .all(|fact| !matches!(
                        fact.body(),
                        SessionFactBody::InputMessageClaimed { .. }
                    )),
                "Kernel claim must reference acceptance without copying its body"
            );
        }
        if let Some(error) = self.commit_admission_refusal.lock().unwrap().clone() {
            self.domain_lookup_fails.store(true, Ordering::Release);
            return Err(error);
        }
        let creates_session = commit.sessions.iter().any(|append| append.header.is_some());
        let creates_turn = commit
            .sessions
            .iter()
            .any(|append| append.header.is_some() && !append.facts.is_empty());
        for append in &commit.sessions {
            if append.header.is_some() && !append.facts.is_empty() {
                self.before_fact_append(&append.session_id).await?;
            }
        }
        let program = commit
            .sessions
            .iter()
            .flat_map(|append| &append.controls)
            .any(|record| matches!(record.body(), AgentControlRecordBody::ProgramRun { .. }));
        let inbox_stop = commit
            .sessions
            .iter()
            .flat_map(|append| &append.controls)
            .any(|record| {
                matches!(
                    record.body(),
                    AgentControlRecordBody::InboxPaused
                        | AgentControlRecordBody::MessageDiscarded { .. }
                )
            });
        if inbox_stop
            && self
                .fail_inbox_stop_before_apply
                .swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected inbox stop failure before apply".into(),
            ));
        }
        let ends_turn = commit
            .sessions
            .iter()
            .flat_map(|append| &append.facts)
            .any(|fact| matches!(fact.body(), SessionFactBody::TurnTerminal { .. }));
        let domain_request = commit.sessions.iter().flat_map(|append| &append.controls).any(|control|
            matches!(control.body(), AgentControlRecordBody::DomainStateCommitted { commit } if commit.request_id().is_some() || commit.source().turn_id().is_some()));
        let parks_wait = commit
            .sessions
            .iter()
            .flat_map(|session| &session.controls)
            .any(|control| matches!(control.body(), AgentControlRecordBody::WaitParked { .. }));
        let resumes_wait = commit
            .sessions
            .iter()
            .flat_map(|session| &session.controls)
            .any(|control| matches!(control.body(), AgentControlRecordBody::WaitResumed { .. }));
        if resumes_wait {
            self.wait_resume_attempts.fetch_add(1, Ordering::AcqRel);
            if let Some(WaitResumeFault::Commit(error)) = &*self.wait_resume_fault.lock().unwrap() {
                return Err(error.clone());
            }
            if self
                .fail_wait_resumes
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
            {
                return Err(StoreError::Io("injected wait resume failure".into()));
            }
        }
        if self
            .pause_agent_commit_before_apply
            .swap(false, Ordering::AcqRel)
        {
            self.agent_commit_before_apply.notify_one();
            self.release_agent_commit_before_apply.notified().await;
        }
        if let Some(guard) = &commit.quiescent_descendants_of
            && self.reject_quiescent_commit.swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::SessionNotQuiescent {
                session: guard.session_id.to_string(),
            });
        }
        let result = self.inner.commit_agent(commit).await;
        if result.is_ok()
            && inbox_stop
            && self
                .fail_inbox_stop_after_apply
                .swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected inbox stop acknowledgement loss".into(),
            ));
        }
        assert!(
            !(result.is_ok()
                && program
                && self.panic_program_after_apply.swap(false, Ordering::AcqRel)),
            "injected cancellation commit panic after apply"
        );
        if result.is_ok() && program && self.fail_program_after_apply.swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected lost program acknowledgement".into(),
            ));
        }
        if result.is_ok()
            && ends_turn
            && self.fail_terminal_after_apply.swap(false, Ordering::AcqRel)
        {
            if self
                .fail_terminal_lookup_after_apply
                .swap(false, Ordering::AcqRel)
            {
                self.terminal_lookup_fails.store(true, Ordering::Release);
            }
            return Err(StoreError::Io(
                "injected lost terminal acknowledgement".into(),
            ));
        }
        if result.is_ok()
            && domain_request
            && self.fail_domain_after_apply.swap(false, Ordering::AcqRel)
        {
            if self
                .fail_domain_lookup_after_apply
                .swap(false, Ordering::AcqRel)
            {
                self.domain_lookup_fails.store(true, Ordering::Release);
            }
            return Err(StoreError::Io(
                "injected lost domain acknowledgement".into(),
            ));
        }
        if result.is_ok()
            && creates_session
            && self
                .fail_agent_creation_after_apply
                .swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected lost creation acknowledgement".into(),
            ));
        }
        if result.is_ok()
            && creates_turn
            && self
                .fail_append_creation_after_apply
                .swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected lost initial Fact acknowledgement".into(),
            ));
        }
        if result.is_ok()
            && parks_wait
            && self
                .fail_wait_park_after_apply
                .swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected lost wait park acknowledgement".into(),
            ));
        }
        if result.is_ok()
            && resumes_wait
            && self
                .fail_wait_resume_after_apply
                .swap(false, Ordering::AcqRel)
        {
            return Err(StoreError::Io(
                "injected lost wait resume acknowledgement".into(),
            ));
        }
        if result.is_ok()
            && self
                .pause_agent_commit_after_apply
                .swap(false, Ordering::AcqRel)
        {
            self.agent_commit_applied.notify_one();
            self.release_agent_commit.notified().await;
        }
        result
    }

    async fn validate_session(
        &self,
        session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<()> {
        if self.failed_validation.lock().unwrap().as_ref() == Some(session_id) {
            return Err(StoreError::Corrupt(
                "injected mechanical validation failure".into(),
            ));
        }
        self.inner.validate_session(session_id).await
    }

    async fn header(
        &self,
        session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<SessionHeader> {
        self.header_read_attempts.fetch_add(1, Ordering::AcqRel);
        let released = self.release_header_reads.notified();
        let blocked_session = self
            .blocked_header_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if self.block_header_reads.load(Ordering::Acquire)
            && blocked_session
                .as_ref()
                .is_none_or(|blocked| blocked == session_id)
        {
            released.await;
        }
        self.inner.header(session_id).await
    }

    async fn read_facts(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<StoreFactPage> {
        self.read_attempts.fetch_add(1, Ordering::AcqRel);
        if self.refuse_fact_page_once.swap(false, Ordering::AcqRel) {
            return Err(StoreError::ReadRequiresCapacity {
                minimum_bytes: maximum_bytes + 1,
            });
        }
        if let Some(page) = self.fact_page_override.lock().unwrap().take() {
            return Ok(page);
        }
        if let Some(message) = self
            .read_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            return Err(StoreError::Io(message));
        }
        let page = self
            .inner
            .read_facts(session_id, after_seq, limit, maximum_bytes)
            .await?;
        if self.pause_read.swap(false, Ordering::AcqRel) {
            self.read_captured.notify_one();
            self.release_read.notified().await;
        }
        Ok(page)
    }

    async fn read_controls(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreControlPage> {
        if let Some(error) = self.control_read_error.lock().unwrap().take() {
            return Err(error);
        }
        if self.count_control_reads_for.lock().unwrap().as_ref() == Some(session_id) {
            self.control_read_attempts.fetch_add(1, Ordering::AcqRel);
        }
        if self.refuse_control_page_once.swap(false, Ordering::AcqRel) {
            return Err(StoreError::ReadRequiresCapacity {
                minimum_bytes: maximum_bytes + 1,
            });
        }
        if let Some(page) = self.control_page_override.lock().unwrap().take() {
            return Ok(page);
        }
        self.inner
            .read_controls(session_id, after_seq, limit, maximum_bytes)
            .await
    }

    async fn read_conversation_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreConversationFactWindow>
    {
        self.inner
            .read_conversation_facts_before(session_id, exclusive_before_seq, limit, maximum_bytes)
            .await
    }

    async fn read_facts_before(
        &self,
        session_id: &SessionId,
        exclusive_before_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreBackwardFactPage> {
        self.reply_pages.fetch_add(1, Ordering::AcqRel);
        let pause = {
            let mut selected = self.pause_reply_for.lock().unwrap();
            if selected.as_ref() == Some(session_id) {
                selected.take();
                true
            } else {
                false
            }
        };
        if pause {
            self.reply_read_entered.notify_one();
            self.release_reply_read.notified().await;
            if self.fail_reply_read.swap(false, Ordering::AcqRel) {
                return Err(StoreError::Io("reply read fixture failure".into()));
            }
        }
        self.inner
            .read_facts_before(
                session_id,
                exclusive_before_seq,
                limit.min(self.reply_page_limit.load(Ordering::Acquire)),
                maximum_bytes,
            )
            .await
    }

    async fn read_turn_facts(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        after_seq: u64,
        limit: usize,
        maximum_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<StoreTurnFactPage> {
        self.inner
            .read_turn_facts(session_id, turn_id, after_seq, limit, maximum_bytes)
            .await
    }

    async fn read_turn_boundary(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
    ) -> rsi_agent_store_protocol::Result<StoreTurnBoundary> {
        if let Some((session, error)) = self.boundary_read_refusal.lock().unwrap().as_ref()
            && session == session_id
        {
            self.turn_boundary_read_attempts
                .fetch_add(1, Ordering::AcqRel);
            return Err(error.clone());
        }
        if self.terminal_lookup_fails.load(Ordering::Acquire) {
            return Err(StoreError::Io("injected terminal lookup failure".into()));
        }
        self.turn_boundary_read_attempts
            .fetch_add(1, Ordering::AcqRel);
        self.turn_boundary_read_started.notify_waiters();
        if self.block_turn_boundary_reads.load(Ordering::Acquire) {
            self.release_turn_boundary_read.notified().await;
        }
        self.inner.read_turn_boundary(session_id, turn_id).await
    }

    async fn resolve_fork_boundary(
        &self,
        session_id: &SessionId,
        point: &rsi_agent_session_protocol::ForkPoint,
        selection: ForkTurnSelection,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreForkBoundary> {
        self.inner
            .resolve_fork_boundary(session_id, point, selection)
            .await
    }

    async fn list_open_turns(
        &self,
        session_id: &SessionId,
        after_accepted_seq: u64,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<StoreOpenTurnPage> {
        self.open_turn_read_attempts.fetch_add(1, Ordering::AcqRel);
        let page = self
            .inner
            .list_open_turns(session_id, after_accepted_seq, limit)
            .await?;
        if self.pause_open_turn_read.swap(false, Ordering::AcqRel) {
            self.open_turn_read_captured.notify_one();
            self.release_open_turn_read.notified().await;
        }
        Ok(page)
    }

    async fn list_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<StoreSessionPage> {
        self.inner.list_sessions(after, limit).await
    }

    async fn list_recent_sessions(
        &self,
        locations: &rsi_agent_store_protocol::ExecutionLocations,
        after: Option<&rsi_agent_store_protocol::StoreRecentSessionCursor>,
        limit: usize,
        edited_domain: Option<&str>,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreRecentSessionPage> {
        self.inner
            .list_recent_sessions(locations, after, limit, edited_domain)
            .await
    }

    async fn list_open_sessions(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<StoreSessionPage> {
        self.inner.list_open_sessions(after, limit).await
    }

    async fn list_ready_messages(
        &self,
        root_session_id: &SessionId,
        after: Option<&rsi_agent_store_protocol::StoreReadyMessageCursor>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreReadyMessagePage> {
        let gate = self.preparation_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.wait(root_session_id).await;
        }
        let mut page = self
            .inner
            .list_ready_messages(root_session_id, after, limit)
            .await?;
        if self.corrupt_next_ready_target.swap(false, Ordering::AcqRel)
            && let Some(message) = page.messages.first_mut()
        {
            message.target = MessageTarget::NextStep;
        }
        Ok(page)
    }

    async fn agent_message_exists(
        &self,
        session: &SessionId,
        message: &MessageId,
    ) -> rsi_agent_store_protocol::Result<bool> {
        self.inner.agent_message_exists(session, message).await
    }

    async fn read_queue_slot(
        &self,
        session: &SessionId,
        slot: &rsi_agent_session_protocol::QueueSlotId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_store_protocol::StoreAgentMessage>> {
        self.inner.read_queue_slot(session, slot).await
    }

    async fn read_queue_mutation(
        &self,
        session: &SessionId,
        operation: &rsi_agent_session_protocol::QueueOperationId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_session_protocol::QueueMutationReceipt>>
    {
        self.inner.read_queue_mutation(session, operation).await
    }

    async fn queue_mutation_count(
        &self,
        session: &SessionId,
    ) -> rsi_agent_store_protocol::Result<usize> {
        self.inner.queue_mutation_count(session).await
    }

    async fn read_mailbox_selection(
        &self,
        session_id: &SessionId,
        selection: rsi_agent_store_protocol::MailboxSelection,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreMailboxSelection> {
        *self
            .mailbox
            .selections
            .lock()
            .unwrap()
            .entry(session_id.clone())
            .or_default() += 1;
        if matches!(selection, rsi_agent_store_protocol::MailboxSelection::Step) {
            self.mailbox
                .claim_selections
                .fetch_add(1, Ordering::Relaxed);
        }
        self.inner
            .read_mailbox_selection(session_id, selection)
            .await
    }

    async fn read_agent_mailbox(
        &self,
        session_id: &SessionId,
        query: MailboxRead,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreAgentMailbox> {
        *self
            .mailbox
            .reads
            .lock()
            .unwrap()
            .entry(session_id.clone())
            .or_default() += 1;
        let mut mailbox = self.inner.read_agent_mailbox(session_id, query).await?;
        mailbox
            .pending
            .truncate(self.mailbox.prefix_limit.load(Ordering::Relaxed));
        assert!(
            !self.mailbox.claim_references.load(Ordering::Relaxed),
            "claim must not read a mailbox payload page"
        );
        Ok(mailbox)
    }

    async fn read_inbox_control_state(
        &self,
        session_id: &SessionId,
        include_pending: bool,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreInboxControlState> {
        let result = self
            .inner
            .read_inbox_control_state(session_id, include_pending)
            .await;
        self.inbox_control_reads.fetch_add(1, Ordering::Release);
        result
    }

    async fn read_agent_mailbox_summary(
        &self,
        session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreAgentMailboxSummary> {
        *self
            .mailbox_summary_reads
            .lock()
            .unwrap()
            .entry(session_id.clone())
            .or_default() += 1;
        self.inner.read_agent_mailbox_summary(session_id).await
    }

    async fn list_ready_roots(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreReadyRootPage> {
        if after.is_some() {
            self.later_ready_page_reads.fetch_add(1, Ordering::AcqRel);
            if self.fail_later_ready_pages.load(Ordering::Acquire) {
                return Err(StoreError::Io("persistent later ready-page failure".into()));
            }
        }
        if self.fail_ready_roots.swap(false, Ordering::AcqRel) {
            return Err(StoreError::Io("transient ready-root scan failure".into()));
        }
        self.inner
            .list_ready_roots(
                after,
                limit.min(self.ready_page_limit.load(Ordering::Acquire)),
            )
            .await
    }

    async fn list_agent_children(
        &self,
        parent_session_id: &SessionId,
        after: Option<&SessionId>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreAgentChildPage> {
        self.inner
            .list_agent_children(parent_session_id, after, limit)
            .await
    }

    async fn read_agent_subtree_snapshot(
        &self,
        parent_session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::StoreAgentSubtreeSnapshot> {
        *self
            .subtree_reads
            .lock()
            .unwrap()
            .entry(parent_session_id.clone())
            .or_default() += 1;
        if self.failed_subtree.lock().unwrap().as_ref() == Some(parent_session_id) {
            return Err(StoreError::Io("persistent subtree failure".into()));
        }
        let attempt = self
            .descendant_snapshot_reads
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        if self.pause_descendant_snapshot_at.load(Ordering::Acquire) == attempt {
            self.descendant_snapshot_blocked.notify_one();
            self.release_descendant_snapshot.notified().await;
        }
        self.inner
            .read_agent_subtree_snapshot(parent_session_id)
            .await
    }

    async fn active_activation(
        &self,
        session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<Option<rsi_agent_store_protocol::StoreActiveActivation>>
    {
        let active = self.inner.active_activation(session_id).await?;
        if active
            .as_ref()
            .is_some_and(|active| active.phase == StoreActivationPhase::Parked)
        {
            match &*self.wait_resume_fault.lock().unwrap() {
                Some(WaitResumeFault::MissingActivation) => return Ok(None),
                Some(WaitResumeFault::Read(error)) => return Err(error.clone()),
                _ => {}
            }
        }
        let mut mismatches = self
            .active_recheck_mismatches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((target, remaining, awaiting_recheck)) = mismatches.as_mut()
            && target == session_id
            && *remaining > 0
            && active.as_ref().is_some_and(|activation| {
                activation.phase == StoreActivationPhase::WaitingForDescendants
            })
        {
            if *awaiting_recheck {
                *awaiting_recheck = false;
                *remaining -= 1;
                return Ok(None);
            }
            *awaiting_recheck = true;
        }
        Ok(active)
    }

    async fn completion_reservation_count(
        &self,
        parent_session_id: &SessionId,
    ) -> rsi_agent_store_protocol::Result<usize> {
        self.inner
            .completion_reservation_count(parent_session_id)
            .await
    }

    async fn list_waiting_activations(
        &self,
        after: Option<&SessionId>,
        limit: usize,
    ) -> rsi_agent_store_protocol::Result<StoreWaitingActivationPage> {
        self.waiting_page_reads.fetch_add(1, Ordering::AcqRel);
        if self.fail_waiting_pages.load(Ordering::Acquire) {
            return Err(StoreError::Io(
                "persistent waiting enumeration failure".into(),
            ));
        }
        self.inner.list_waiting_activations(after, limit).await
    }

    async fn checkpoint_target(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        after_seq: u64,
        min_facts: u64,
        min_bytes: usize,
    ) -> rsi_agent_store_protocol::Result<Option<u64>> {
        self.inner
            .checkpoint_target(session_id, turn_id, after_seq, min_facts, min_bytes)
            .await
    }

    async fn read_context_checkpoint(
        &self,
        session_id: &SessionId,
        reservation: rsi_api_protocol::ByteAdmission,
    ) -> rsi_agent_store_protocol::Result<Option<StoredContextCheckpoint>> {
        self.inner
            .read_context_checkpoint(session_id, reservation)
            .await
    }

    async fn write_context_checkpoint(
        &self,
        write: WriteContextCheckpoint,
    ) -> rsi_agent_store_protocol::Result<()> {
        if self.fail_checkpoint_write.swap(false, Ordering::AcqRel) {
            return Err(StoreError::Io("injected checkpoint write failure".into()));
        }
        self.inner.write_context_checkpoint(write).await
    }

    async fn retain_cas(
        &self,
        object: &CasObjectRef,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::PreparedCasObject> {
        self.inner.retain_cas(object).await
    }
    async fn put_cas(
        &self,
        bytes: Arc<[u8]>,
    ) -> rsi_agent_store_protocol::Result<rsi_agent_store_protocol::PreparedCasObject> {
        self.cas_writes.fetch_add(1, Ordering::SeqCst);
        self.inner.put_cas(bytes).await
    }

    async fn read_cas(
        &self,
        object: &CasObjectRef,
        admission: rsi_api_protocol::ByteAdmission,
    ) -> rsi_agent_store_protocol::Result<rsi_api_protocol::RetainedBytes> {
        if self.missing_cas.lock().unwrap().as_ref() == Some(&object.sha256) {
            return Err(StoreError::NotFound(object.sha256.clone()));
        }
        self.inner.read_cas(object, admission).await
    }
}

#[derive(Debug)]
struct RecordingFinalizer {
    name: &'static str,
    calls: Arc<Mutex<Vec<&'static str>>>,
    fail: bool,
}

#[derive(Debug)]
struct CoordinatedFinalizer {
    entered: Arc<AtomicUsize>,
    entered_changed: Arc<Notify>,
    release: Arc<Notify>,
    fail: bool,
}

#[async_trait]
impl TurnFinalizer for CoordinatedFinalizer {
    async fn finalize(
        &self,
        _context: &TurnFinalizationContext,
    ) -> rsi_agent_turn_protocol::FinalizationResult<TurnFinalizationReport> {
        self.entered.fetch_add(1, Ordering::AcqRel);
        self.entered_changed.notify_waiters();
        self.release.notified().await;
        if self.fail {
            Err(TurnFinalizationError::Failed {
                code: "test.concurrent_failure".into(),
                message: "concurrent finalizer failed".into(),
            })
        } else {
            Ok(TurnFinalizationReport::complete())
        }
    }
}

#[derive(Debug)]
struct PanickingFinalizer;

#[async_trait]
impl TurnFinalizer for PanickingFinalizer {
    async fn finalize(
        &self,
        _context: &TurnFinalizationContext,
    ) -> rsi_agent_turn_protocol::FinalizationResult<TurnFinalizationReport> {
        panic!("test finalizer panic")
    }
}

#[async_trait]
impl TurnFinalizer for RecordingFinalizer {
    async fn finalize(
        &self,
        _context: &TurnFinalizationContext,
    ) -> rsi_agent_turn_protocol::FinalizationResult<TurnFinalizationReport> {
        self.calls.lock().unwrap().push(self.name);
        if self.fail {
            return Err(TurnFinalizationError::Failed {
                code: "test.failed".into(),
                message: "test finalizer failed".into(),
            });
        }
        Ok(TurnFinalizationReport::complete())
    }
}

fn client_turn_id() -> TurnId {
    static NEXT_CLIENT_TURN: AtomicUsize = AtomicUsize::new(1);
    TurnId::new(format!(
        "caller-turn-{}",
        NEXT_CLIENT_TURN.fetch_add(1, Ordering::Relaxed)
    ))
    .unwrap()
}

#[derive(Debug)]
struct SourceOnlyTools;

#[derive(Debug)]
struct DropOwner(Arc<AtomicUsize>);

impl Drop for DropOwner {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }
}

#[async_trait]
impl ToolRuntime for SourceOnlyTools {
    fn visit_definitions(&self, visitor: &mut dyn FnMut(&rsi_tools_protocol::ToolDefinition)) {
        let definitions: Vec<ToolDefinition> = {
            // These fixtures publish source-bound effects directly; keep the frozen
            // child policy honest even though they never invoke a Tool executor.
            ["fixture_control", "echo"]
                .into_iter()
                .map(|name| {
                    ToolDefinition::new(name, "Test source", serde_json::json!({"type":"object"}))
                        .unwrap()
                })
                .collect()
        };
        for definition in definitions {
            visitor(&definition);
        }
    }

    fn scheduling(&self, name: &str) -> Option<rsi_tools_protocol::ToolScheduling> {
        self.definition(name)
            .map(|definition| definition.scheduling())
    }
    fn program_role(&self, name: &str) -> Option<rsi_tools_protocol::ToolProgramRole> {
        self.definition(name)
            .map(|definition| definition.program_role())
    }
    fn program_roles(
        &self,
    ) -> std::collections::BTreeMap<String, rsi_tools_protocol::ToolProgramRole> {
        self.definitions()
            .into_iter()
            .filter(|definition| {
                definition.program_role() != rsi_tools_protocol::ToolProgramRole::Unavailable
            })
            .map(|definition| (definition.name().to_owned(), definition.program_role()))
            .collect()
    }
    fn definition(&self, name: &str) -> Option<rsi_tools_protocol::ToolDefinition> {
        self.definitions()
            .into_iter()
            .find(|definition| definition.name() == name)
    }

    fn prepare(
        &self,
        _: rsi_tools_protocol::ToolInvocation,
    ) -> rsi_tools_protocol::Result<Box<dyn PreparedToolCall>> {
        Err(ToolError::Execution("empty test Tool catalog".into()))
    }

    fn query(
        &self,
        _identity: &ToolResultIdentity,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        Err(ToolError::Execution("empty test Tool catalog".into()))
    }

    async fn wait(
        &self,
        _identity: &ToolResultIdentity,
        _cancellation: CancellationToken,
    ) -> rsi_tools_protocol::Result<RetainedToolResult> {
        Err(ToolError::Execution("empty test Tool catalog".into()))
    }

    fn commit(&self, _identity: &ToolResultIdentity) -> rsi_tools_protocol::Result<()> {
        Err(ToolError::Execution("empty test Tool catalog".into()))
    }
}

#[derive(Debug)]
struct TestComposition;

fn test_pin(preset_id: &AgentPresetId) -> AgentCompositionPin {
    test_pin_with_digest(preset_id, 'a')
}

fn test_pin_with_digest(preset_id: &AgentPresetId, digit: char) -> AgentCompositionPin {
    AgentCompositionPin::new(
        preset_id.clone(),
        digit.to_string().repeat(64),
        Arc::new(SourceOnlyTools),
        Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
        rsi_agent_composition_protocol::DomainCatalog::default(),
        rsi_agent_composition_protocol::ContributionCatalog::default(),
        Arc::new(()),
    )
    .unwrap()
}

#[derive(Debug)]
struct MutableComposition {
    digest_digit: Mutex<char>,
    unavailable: AtomicBool,
    calls: AtomicUsize,
}

#[derive(Debug)]
struct DropTrackingComposition {
    calls: AtomicUsize,
    drops: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct UnboundedDiagnosticComposition;

#[async_trait]
impl AgentComposition for UnboundedDiagnosticComposition {
    async fn default_preset_id(&self) -> Result<AgentPresetId, AgentCompositionError> {
        Ok(AgentPresetId::new("test-agent").unwrap())
    }

    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin, AgentCompositionError> {
        Err(AgentCompositionError::Unavailable {
            preset_id: preset_id.clone(),
            reason: "界".repeat(MAXIMUM_AGENT_DIAGNOSTIC_BYTES),
        })
    }
}

#[async_trait]
impl AgentComposition for DropTrackingComposition {
    async fn default_preset_id(&self) -> Result<AgentPresetId, AgentCompositionError> {
        Ok(AgentPresetId::new("test-agent").unwrap())
    }

    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin, AgentCompositionError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        AgentCompositionPin::new(
            preset_id.clone(),
            "a".repeat(64),
            Arc::new(SourceOnlyTools),
            Arc::new(rsi_agent_context::DefaultContextBuilder::default()),
            rsi_agent_composition_protocol::DomainCatalog::default(),
            rsi_agent_composition_protocol::ContributionCatalog::default(),
            Arc::new(DropOwner(Arc::clone(&self.drops))),
        )
    }
}

impl MutableComposition {
    fn new(digest_digit: char) -> Self {
        Self {
            digest_digit: Mutex::new(digest_digit),
            unavailable: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
        }
    }

    fn select_digest(&self, digest_digit: char) {
        *self.digest_digit.lock().unwrap() = digest_digit;
    }

    fn set_unavailable(&self) {
        self.unavailable.store(true, Ordering::Release);
    }
}

#[async_trait]
impl AgentComposition for MutableComposition {
    async fn default_preset_id(&self) -> Result<AgentPresetId, AgentCompositionError> {
        Ok(AgentPresetId::new("test-agent").unwrap())
    }

    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin, AgentCompositionError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        if self.unavailable.load(Ordering::Acquire) {
            return Err(AgentCompositionError::Unavailable {
                preset_id: preset_id.clone(),
                reason: "test preset source is unavailable".into(),
            });
        }
        Ok(test_pin_with_digest(
            preset_id,
            *self.digest_digit.lock().unwrap(),
        ))
    }
}

#[async_trait]
impl AgentComposition for TestComposition {
    async fn default_preset_id(&self) -> Result<AgentPresetId, AgentCompositionError> {
        Ok(AgentPresetId::new("test-agent").unwrap())
    }

    async fn pin(
        &self,
        preset_id: &AgentPresetId,
        _seed: Option<&rsi_agent_composition_protocol::AgentGenerationSeed>,
    ) -> Result<AgentCompositionPin, AgentCompositionError> {
        Ok(test_pin(preset_id))
    }
}

fn composition() -> Arc<dyn AgentComposition> {
    Arc::new(TestComposition)
}

#[derive(Clone, Debug)]
struct TestCompositionFactory;

#[async_trait]
impl PluginFactory for TestCompositionFactory {
    fn prepare(&self, _desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(Value::Null))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let supply = plan
            .context()
            .provide_local::<AgentCompositionContract>(composition())?;
        plan.defer(
            "withdraw test Agent composition",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

fn fresh(header: SessionHeader) -> SubmitSession {
    let pin = test_pin(header.agent_preset_id());
    SubmitSession::Fresh(PreparedFreshSession::new(header, pin).unwrap())
}

async fn resume(kernel: &AgentKernel, session_id: SessionId) -> SubmitSession {
    SubmitSession::Resume(kernel.prepare_resume(&session_id).await.unwrap())
}

fn profile() -> FrozenAgentSettings {
    FrozenAgentSettings::new(
        "default",
        "system",
        ModelRef::new("deployment", "model").unwrap(),
        SandboxMode::WorkspaceWrite,
        false,
    )
    .unwrap()
}

fn header(session_id: &str) -> SessionHeader {
    SessionHeader::new_local(
        SessionId::new(session_id).unwrap(),
        1,
        "/workspace",
        AgentPresetId::new("test-agent").unwrap(),
        profile(),
    )
    .unwrap()
}

fn snapshot() -> PreparedCallSnapshot {
    PreparedCallSnapshot {
        language_settings: Some(
            rsi_ai_protocol::PreparedLanguageSettings::new(
                rsi_ai_protocol::LanguageProfile::new(
                    100_000,
                    1_000,
                    10_000,
                    rsi_ai_protocol::ToolDialect::Responses,
                    true,
                    rsi_ai_protocol::ImageToolResultCapability::No,
                    vec![],
                )
                .unwrap(),
                None,
            )
            .unwrap(),
        ),
        call_id: "call-1".into(),
        deployment_id: "deployment".into(),
        provider_family: "test".into(),
        capability: AiCapability::Language,
        model: "model".into(),
        protocol: "test".into(),
        transport: "memory".into(),
        endpoint_fingerprint: "endpoint".into(),
        config_generation: 1,
        credential_source: None,
        retry_policy: RetryPolicy::default(),
    }
}

fn accepted_fact(seq: u64, turn_id: &TurnId) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::TurnAccepted {
            reasoning_effort: None,
            turn_id: turn_id.clone(),
            text: "hello".into(),
            model: None,
            sandbox: SandboxMode::WorkspaceWrite,
            require_approval: false,
        },
    )
    .unwrap()
}

fn model_intent_fact(seq: u64, turn_id: &TurnId, effect_id: &EffectId) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::ModelIntent {
            evidence: rsi_agent_session_protocol::RequestEvidence::Unavailable {
                reason: rsi_agent_session_protocol::EvidenceUnavailable::NotCaptured,
            },
            price_quote: None,
            purpose: rsi_agent_session_protocol::ModelPurpose::Conversation,
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
            snapshot: snapshot(),
        },
    )
    .unwrap()
}

fn model_started_fact(seq: u64, turn_id: &TurnId, effect_id: &EffectId) -> SessionFact {
    SessionFact::new(
        seq,
        seq,
        SessionFactBody::ModelStarted {
            turn_id: turn_id.clone(),
            effect_id: effect_id.clone(),
        },
    )
    .unwrap()
}

fn model_finished_fact(seq: u64, turn_id: &TurnId, effect_id: &EffectId) -> SessionFact {
    SessionFact::new(seq, seq, text_attempt(turn_id, effect_id, "done".into())).unwrap()
}

async fn observe_current(
    kernel: &AgentKernel,
    store: &dyn SessionStore,
    id: &SessionId,
) -> rsi_agent_turn_protocol::SessionObservationStream {
    let head = store.read_watermarks(id).await.unwrap();
    kernel
        .observe_session(
            id,
            ObservationCursor {
                fact_seq: head.durable_fact_seq,
                control_seq: head.durable_control_seq,
            },
        )
        .await
        .unwrap()
}

async fn kernel(store: Arc<MemoryStore>) -> AgentKernel {
    let store: Arc<dyn SessionStore> = store;
    AgentKernel::recover_with_clock(store, composition(), Arc::new(FixedClock))
        .await
        .unwrap()
}

async fn append_terminal_history(store: &MemoryStore, session_id: &str, turns: usize) {
    let session_id = SessionId::new(session_id).unwrap();
    let mut facts = Vec::with_capacity(turns * 2);
    for index in 0..turns {
        let turn_id = TurnId::new(format!("turn-history-{index}")).unwrap();
        let accepted_seq = u64::try_from(index * 2 + 1).unwrap();
        facts.push(
            SessionFact::new(
                accepted_seq,
                1,
                SessionFactBody::TurnAccepted {
                    reasoning_effort: None,
                    turn_id: turn_id.clone(),
                    text: "done".into(),
                    model: None,
                    sandbox: SandboxMode::WorkspaceWrite,
                    require_approval: false,
                },
            )
            .unwrap(),
        );
        facts.push(
            SessionFact::new(
                accepted_seq + 1,
                1,
                SessionFactBody::TurnTerminal {
                    turn_id,
                    outcome: TurnOutcome::Completed,
                    result: None,
                },
            )
            .unwrap(),
        );
    }
    let Some(first) = facts.first() else {
        return;
    };
    append_creation(store, header(session_id.as_str()), first.clone()).await;
    let mut expected_seq = 1;
    for batch_facts in facts[1..].chunks(512) {
        rsi_agent_testkit::append_history_fixture(
            store,
            AppendBatch {
                session_id: session_id.clone(),
                expected_seq,
                header: None,
                facts: batch_facts.iter().cloned().map(Into::into).collect(),
            },
        )
        .await
        .unwrap();
        expected_seq = batch_facts.last().unwrap().seq();
    }
}

async fn append_creation(store: &dyn SessionStore, header: SessionHeader, first: SessionFact) {
    let pin = test_pin(header.agent_preset_id());
    let initial = PreparedFreshSession::new(header, pin).unwrap();
    store
        .commit_agent(rsi_agent_store_protocol::AtomicAgentCommit {
            sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                session_id: initial.header().session_id().clone(),
                expected_fact_seq: 0,
                expected_control_seq: 0,
                header: Some(initial.header().clone()),
                facts: vec![Arc::new(first)],
                controls: vec![
                    rsi_agent_session_protocol::AgentControlRecord::new(
                        1,
                        initial.header().created_at_ms(),
                        AgentControlRecordBody::DomainStateCommitted {
                            commit: initial.initial_commit().unwrap(),
                        },
                    )
                    .unwrap(),
                ],
            }],
            required_active_activations: vec![],
            quiescent_descendants_of: None,
        })
        .await
        .unwrap();
}

async fn submit(
    kernel: &AgentKernel,
    session_id: &str,
    text: &str,
) -> rsi_agent_turn_protocol::SubmittedTurn {
    submit_in(kernel, fresh(header(session_id)), text).await
}

async fn submit_in(
    kernel: &AgentKernel,
    session: SubmitSession,
    text: &str,
) -> rsi_agent_turn_protocol::SubmittedTurn {
    kernel
        .submit(SubmitTurn {
            reasoning_effort: None,
            turn_id: client_turn_id(),
            session,
            text: text.into(),
            model: None,
            sandbox: None,
        })
        .await
        .unwrap()
}

fn mailbox_message(message_id: &str) -> AgentMessage {
    AgentMessage {
        message_id: MessageId::new(message_id).unwrap(),
        source: AgentMessageSource::Human { attribution: None },
        content: vec![AgentMessageContent::Text {
            text: "hello from mailbox".into(),
        }],
        options: MessageOptions::default(),
    }
}

#[path = "kernel/agent_lifecycle.rs"]
mod agent_lifecycle;
#[path = "kernel/capacity_and_observation.rs"]
mod capacity_and_observation;
#[path = "kernel/commands.rs"]
mod commands;
#[path = "kernel/contributions.rs"]
mod contributions;
#[path = "kernel/domains.rs"]
mod domains;
#[path = "kernel/fork_and_scheduler.rs"]
mod fork_and_scheduler;
#[path = "kernel/generations.rs"]
mod generations;
#[path = "kernel/jobs.rs"]
mod jobs;
#[path = "kernel/mailbox_claim.rs"]
mod mailbox_claim;
#[path = "kernel/model_attempts.rs"]
mod model_attempts;
#[path = "kernel/recovery_and_finalization.rs"]
mod recovery_and_finalization;
#[path = "kernel/settlement.rs"]
mod settlement;
#[path = "kernel/store_isolation.rs"]
mod store_isolation;
#[path = "kernel/submission.rs"]
mod submission;
#[path = "kernel/workspace_and_mailbox.rs"]
mod workspace_and_mailbox;

async fn wait_for_settlement(store: &dyn SessionStore, session_id: &SessionId) {
    let budget = std::time::Duration::from_secs(
        ((rsi_agent_session_protocol::MAXIMUM_AGENT_TREE_DEPTH as u64) + 3) * 5,
    );
    tokio::time::timeout(budget, async {
        while store
            .read_agent_subtree_snapshot(session_id)
            .await
            .unwrap()
            .session
            .has_active_activation
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("runtime settlement did not converge");
}

#[path = "kernel/mutations.rs"]
mod mutations;
#[path = "kernel/steering.rs"]
mod steering;

#[path = "kernel/human_wait.rs"]
mod human_wait;

#[path = "kernel/prepared_input.rs"]
mod prepared_input;
#[path = "kernel/request_evidence.rs"]
mod request_evidence;
#[path = "kernel/tool_origin.rs"]
mod tool_origin;
use tool_origin::control_tool_caller;

#[path = "kernel/structured.rs"]
mod structured;

#[path = "kernel/inbox_stop.rs"]
mod inbox_stop;
#[path = "kernel/queue.rs"]
mod queue;

#[path = "kernel/execution_authority.rs"]
mod execution_authority;

fn touched(turn: &TurnId, text: &str) -> SessionFactBody {
    SessionFactBody::WorkspaceTouched {
        turn_id: turn.clone(),
        step_id: StepId::new("fixture-step").unwrap(),
        effect_id: EffectId::new("fixture-effect").unwrap(),
        paths: vec![format!("/{text}")],
    }
}
fn start_step(turn: &TurnId) -> SessionFactBody {
    SessionFactBody::StepStarted {
        turn_id: turn.clone(),
        step_id: StepId::new("fixture-step").unwrap(),
    }
}

/// Durable recovery fixtures include the same unchanged input decision as the executor.
fn prepared_history(facts: Vec<SessionFact>) -> Vec<SessionFact> {
    use rsi_agent_session_protocol::{
        InputClaimRef, PreparedInput, StepInputDecision, StepOutcome,
    };
    let mut prepared = Vec::new();
    for fact in facts {
        let seq = prepared.len() as u64 + 1;
        let body = fact.into_body();
        let turn = match &body {
            SessionFactBody::TurnAccepted { turn_id, .. } => Some(turn_id.clone()),
            _ => None,
        };
        prepared.push(SessionFact::new(seq, seq, body).unwrap());
        if let Some(turn_id) = turn {
            let step_id = StepId::new("fixture-input").unwrap();
            for body in [
                SessionFactBody::StepStarted {
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                },
                SessionFactBody::StepInputsPrepared {
                    turn_id: turn_id.clone(),
                    step_id: step_id.clone(),
                    decision: StepInputDecision::enter(vec![PreparedInput::Claimed {
                        claim: InputClaimRef::new(seq, 0).unwrap(),
                    }])
                    .unwrap(),
                },
                SessionFactBody::StepEnded {
                    turn_id,
                    step_id,
                    outcome: StepOutcome::Completed,
                },
            ] {
                let seq = prepared.len() as u64 + 1;
                prepared.push(SessionFact::new(seq, seq, body).unwrap());
            }
        }
    }
    prepared
}
fn text_attempt(turn: &TurnId, effect: &EffectId, text: String) -> SessionFactBody {
    SessionFactBody::ModelAttemptSettled {
        turn_id: turn.clone(),
        effect_id: effect.clone(),
        purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
        attempt: rsi_agent_session_protocol::ModelAttemptLog::from_events(
            [
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text(text),
                },
                LanguageEvent::ContentFinished { index: 0 },
                LanguageEvent::Finished {
                    reason: rsi_ai_protocol::FinishReason::Stop,
                    replay: None,
                },
            ]
            .into_iter()
            .map(|event| (0, event)),
            true,
        )
        .unwrap(),
    }
}

#[path = "kernel/authority_properties.rs"]
mod authority_properties;
