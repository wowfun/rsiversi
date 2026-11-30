//! Incremental native Rust `SessionFact` / `AgentControlRecord` -> DSH `0.2.3-alpha.3` event & projection engine,
//! live `assistant-stream` / interaction waterfall bridge, `/api/changes.*`, `/api/present.*`, and `/api/session.*`.

use super::{
    mux::{BoxJsonStream, EventHub, RemoteError},
    workspace_files::WorkspaceFileRuntime,
};
use async_stream::stream;
use bytes::Bytes;
use flate2::{Compression, Crc, write::DeflateEncoder};
use futures_util::StreamExt as _;
use http::{Method, Response, StatusCode, header};
use rsi_agent_session_protocol::{
    AgentCancelCause, AgentControlRecord, AgentControlRecordBody, AgentMessage,
    AgentMessageContent, AgentMessageSource, CancelReason, DomainMutationSource, EffectId,
    InputMessageSource, ManualCompactionEvent, MessageId, MessageTarget, ModelAttemptLog,
    ModelEventCursor, ModelEventPurpose, ModelPurpose, ModelSelection, PreparedInput,
    PreparedInputRole, ProjectionCursor, QueueSlot, QueueSlotId, SessionFact, SessionFactBody,
    SessionHeader, SessionId, SessionPermission, SessionProjectionSnapshot, StepInputDecision,
    ToolOrigin, ToolRejection, TurnId, TurnOutcome,
};
use rsi_agent_store_protocol::{SessionStore, StoreError};
use rsi_agent_turn_protocol::{
    ModelLiveStatus, ObservationCursor, SessionObservation, SessionProjections,
};
use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent, TokenUsage};
use rsi_api_http::{ApplicationBody, application_body_bytes, application_body_empty};
use rsi_api_protocol::{ApiDispatch, CallOrigin};
use rsi_approval_protocol::{ApprovalDecision, ApprovalRequest};
use rsi_navigation::Navigation;
use rsi_session_protocol::{AgentSettingsSource, SessionError, SessionHandle, SessionIngress};
use rsi_tools_protocol::ToolContent;
use rsi_user_questions_protocol::{QuestionAnswer, QuestionRequest};
use rsi_workspace_protocol::{WorkspaceIngress, WorkspaceKey};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::Write as _,
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicUsize, Ordering as AtomicOrdering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

const PLAN_POLICY_DOMAIN: &str = "rsi.plan-policy";
const PLAN_POLICY_VIEW: &str = "rsi.plan-policy.view";
const MAX_CACHED_COLD_SESSIONS: usize = 64;
const MAX_RECENT_SESSION_PAGES: usize = 16;
const SESSION_SEARCH_LIMIT: usize = 20;
const LAG_EVENT_REPLAY_CAP: usize = 128;

const SUMMARY_KEYS: &[&str] = &[
    "modelSelection",
    "agentPreset",
    "goal",
    "plan",
    "title",
    "tokenUsage",
    "userQuestions",
];

// Dirty projection bitmask flags (`S9`)
const DIRTY_MODEL: u32 = 1 << 0;
const DIRTY_PRESET: u32 = 1 << 1;
const DIRTY_CWD: u32 = 1 << 2;
const DIRTY_GOAL: u32 = 1 << 3;
const DIRTY_PLAN: u32 = 1 << 4;
const DIRTY_PERMISSIONS: u32 = 1 << 5;
const DIRTY_INBOX: u32 = 1 << 6;
const DIRTY_STATS: u32 = 1 << 7;
const DIRTY_TITLE: u32 = 1 << 8;
const DIRTY_OUTLINE: u32 = 1 << 9;
const DIRTY_TOKENS: u32 = 1 << 10;
const DIRTY_STATIC: u32 = 1 << 11;
const DIRTY_ALL: u32 = (1 << 12) - 1;

#[derive(Clone, Debug)]
struct PendingToolCall {
    id: String,
    name: String,
    arguments: String,
    model_effect: String,
    tool_effect: Option<String>,
    call_seq: Option<usize>,
    started: bool,
    turn: u64,
    step: u64,
}

#[derive(Clone, Debug)]
struct ActiveModelCapture {
    effect_id: String,
    provider: String,
    model: String,
    started_at_ms: Option<u64>,
}

#[derive(Clone, Debug)]
struct ClaimedInputFact {
    fact_seq: u64,
    messages: Vec<Value>,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingQueueEntry {
    pub id: String,
    pub slot_id: QueueSlotId,
    pub wire_id: String,
    pub wire_source: Value,
    pub target: &'static str,
    pub rpc_id: Option<String>,
    pub source_kind: String,
    pub content: Vec<Value>,
    pub emitted_splice: bool,
    pub waking_idle: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedQueueItem {
    pub message_id: MessageId,
    pub slot_id: QueueSlotId,
    pub target: &'static str,
    pub active_turn_id: Option<TurnId>,
    pub rpc_id: Option<String>,
}

#[derive(Clone, Debug)]
struct PendingAssistantStart {
    attempt_id: String,
    started_after_seq: i64,
    turn: u64,
    step: u64,
}

#[derive(Clone, Debug)]
struct LiveAssistantAttempt {
    attempt_id: String,
    started_after_seq: i64,
    turn: u64,
    step: u64,
    next_index: u64,
    stream: Vec<Value>,
}

#[derive(Clone, Debug, Default)]
struct LiveAssistantState {
    revision: u64,
    pending_start: Option<PendingAssistantStart>,
    last_settled_attempt: Option<String>,
    active: Option<LiveAssistantAttempt>,
}

impl LiveAssistantState {
    fn snapshot_json(&self) -> Value {
        match &self.active {
            Some(active) => json!({
                "revision": self.revision,
                "activeAttempt": {
                    "attemptId": active.attempt_id,
                    "startedAfterSeq": active.started_after_seq,
                    "turn": active.turn,
                    "step": active.step,
                    "nextIndex": active.next_index,
                    "stream": active.stream,
                }
            }),
            None => json!({ "revision": self.revision }),
        }
    }
}

#[derive(Debug)]
struct SessionLiveSlot {
    assistant: Mutex<LiveAssistantState>,
    assistant_notify: Notify,
    follow_tx: broadcast::Sender<Value>,
    followers: AtomicUsize,
}

impl Default for SessionLiveSlot {
    fn default() -> Self {
        let (follow_tx, _) = broadcast::channel(1024);
        Self {
            assistant: Mutex::new(LiveAssistantState::default()),
            assistant_notify: Notify::new(),
            follow_tx,
            followers: AtomicUsize::new(0),
        }
    }
}

struct FollowerGuard {
    slot: Arc<SessionLiveSlot>,
}

impl Drop for FollowerGuard {
    fn drop(&mut self) {
        self.slot.followers.fetch_sub(1, AtomicOrdering::AcqRel);
    }
}

#[derive(Debug)]
pub(crate) struct ProjectedSession {
    session_id: SessionId,
    header: SessionHeader,
    cwd: String,
    agent_preset: String,
    model_next: Value,
    model_last_used: Value,
    permissions_current: Value,
    plan_active: bool,
    goal_current: Value,
    title_current: Value,
    title_is_custom: bool,
    pub(crate) events: Vec<Value>,
    surface_nodes: Vec<usize>,
    fact_cursor: u64,
    control_cursor: u64,
    pending_controls: Vec<(u64, AgentControlRecord)>,
    turn: u64,
    step: u64,
    turn_id: Option<String>,
    step_id: Option<String>,
    step_open: bool,
    cancel_cause: Option<Value>,
    active_model: Option<ActiveModelCapture>,
    pending_calls: Vec<PendingToolCall>,
    claimed_inputs: Vec<ClaimedInputFact>,
    pending_compaction: Option<(String, Option<u64>, Option<String>, u64)>,
    compaction_settlement: Option<(String, String, String, Vec<Value>, Option<Value>)>,
    inbox: BTreeMap<String, PendingQueueEntry>,
    inbox_order: Vec<String>,
    stats_turns: u64,
    stats_steps: u64,
    stats_llm_ms: u64,
    stats_tool_ms: u64,
    stats_ttft_ms: u64,
    stats_ttft_steps: u64,
    stats_decode_ms: u64,
    stats_decode_tokens: u64,
    tool_started_at: HashMap<String, u64>,
    uncached_input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    last_total_tokens: u64,
    turn_outline: Vec<Value>,
    current_turn_prompt: Option<(usize, String)>,
    changes_turn_by_seq: HashMap<usize, (u64, TurnId, String)>,
    published_proj: HashMap<String, (i64, Value)>,
    dirty_projections: u32,
    updated_at_ms: u64,
    last_accessed: Instant,
}

impl ProjectedSession {
    fn new(header: SessionHeader) -> Self {
        let cwd = header.canonical_cwd().to_owned();
        let preset = header.agent_preset_id().as_str().to_owned();
        let default_model = header.settings().default_model();
        let mut next_model = json!({
            "provider": default_model.deployment(),
            "model": default_model.model(),
        });
        if let Some(effort) = header.settings().default_reasoning_effort() {
            next_model["reasoningEffort"] = json!(effort.as_str());
        }
        let permission = if let Some(perm) = header.settings().permission() {
            json!(perm.preset)
        } else {
            serde_json::to_value(header.settings().sandbox())
                .unwrap_or_else(|_| json!("workspace-write"))
        };
        let created_at = header.created_at_ms();
        Self {
            session_id: header.session_id().clone(),
            header,
            cwd,
            agent_preset: preset,
            model_next: next_model,
            model_last_used: Value::Null,
            permissions_current: permission,
            plan_active: false,
            goal_current: Value::Null,
            title_current: Value::Null,
            title_is_custom: false,
            events: Vec::new(),
            surface_nodes: Vec::new(),
            fact_cursor: 0,
            control_cursor: 0,
            pending_controls: Vec::new(),
            turn: 0,
            step: 0,
            turn_id: None,
            step_id: None,
            step_open: false,
            cancel_cause: None,
            active_model: None,
            pending_calls: Vec::new(),
            claimed_inputs: Vec::new(),
            pending_compaction: None,
            compaction_settlement: None,
            inbox: BTreeMap::new(),
            inbox_order: Vec::new(),
            stats_turns: 0,
            stats_steps: 0,
            stats_llm_ms: 0,
            stats_tool_ms: 0,
            stats_ttft_ms: 0,
            stats_ttft_steps: 0,
            stats_decode_ms: 0,
            stats_decode_tokens: 0,
            tool_started_at: HashMap::new(),
            uncached_input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            last_total_tokens: 0,
            turn_outline: Vec::new(),
            current_turn_prompt: None,
            changes_turn_by_seq: HashMap::new(),
            published_proj: HashMap::new(),
            dirty_projections: DIRTY_ALL,
            updated_at_ms: created_at,
            last_accessed: Instant::now(),
        }
    }

    pub(crate) fn cursor(&self) -> i64 {
        if self.events.is_empty() {
            -1
        } else {
            (self.events.len() - 1) as i64
        }
    }

    fn dsh_header(&self) -> Value {
        let mut hdr = json!({
            "id": self.session_id.as_str(),
            "version": 4,
            "createdAt": self.header.created_at_ms(),
            "cwd": self.header.canonical_cwd(),
            "isSeeded": self.header.history_origin().is_some(),
            "delegationDepth": self.header.fork_origin().map_or(0, |f| f.path.depth()),
            "agentPreset": self.agent_preset,
        });
        if let Some(origin) = self.header.fork_origin() {
            hdr["parentSession"] = json!(origin.parent.session_id().as_str());
            hdr["origin"] = json!("subagent");
        } else if let Some(history) = self.header.history_origin() {
            hdr["parentSession"] = json!(history.parent_session_id.as_str());
        }
        hdr
    }

    fn inbox_projection_value(&self) -> Value {
        let mut next_turn_q = Vec::new();
        let mut next_step_q = Vec::new();
        let suppress_lone_waking = self.turn_id.is_none() && self.inbox.len() == 1;
        for id in &self.inbox_order {
            if let Some(entry) = self.inbox.get(id) {
                if suppress_lone_waking && entry.waking_idle {
                    continue;
                }
                let msg = inbox_entry_wire(entry);
                if entry.target == "next-step" {
                    next_step_q.push(msg);
                } else {
                    next_turn_q.push(msg);
                }
            }
        }
        json!({
            "next-turn": next_turn_q,
            "next-step": next_step_q,
        })
    }

    fn context_pressure_value(&self) -> Value {
        if self.last_total_tokens > 0 {
            json!({
                "pressureTokens": self.last_total_tokens,
                "projectedTokens": self.last_total_tokens,
                "contextWindow": 128_000,
            })
        } else {
            json!({
                "contextWindow": 128_000,
            })
        }
    }

    pub(super) fn projection_values(&self) -> Map<String, Value> {
        let mut map = Map::new();
        self.populate_selected_projections(&mut map, DIRTY_ALL);
        map
    }

    fn populate_selected_projections(&self, map: &mut Map<String, Value>, mask: u32) {
        if mask & DIRTY_MODEL != 0 {
            map.insert(
                "modelSelection".into(),
                json!({
                    "lastUsed": self.model_last_used,
                    "next": self.model_next,
                }),
            );
        }
        if mask & DIRTY_PRESET != 0 {
            map.insert("agentPreset".into(), json!(self.agent_preset));
        }
        if mask & DIRTY_CWD != 0 {
            map.insert("workingDirectory".into(), json!(self.cwd));
        }
        if mask & DIRTY_GOAL != 0 {
            map.insert("goal".into(), self.goal_current.clone());
        }
        if mask & DIRTY_PLAN != 0 {
            map.insert(
                "plan".into(),
                json!({ "active": self.plan_active, "pending": false }),
            );
        }
        if mask & DIRTY_PERMISSIONS != 0 {
            map.insert(
                "permissions".into(),
                json!({ "currentValue": self.permissions_current }),
            );
        }
        if mask & DIRTY_INBOX != 0 {
            map.insert("inbox".into(), self.inbox_projection_value());
        }
        if mask & DIRTY_STATS != 0 {
            map.insert(
                "sessionStats".into(),
                json!({
                    "turns": self.stats_turns,
                    "steps": self.stats_steps,
                    "llmMs": self.stats_llm_ms,
                    "toolMs": self.stats_tool_ms,
                    "ttftMs": self.stats_ttft_ms,
                    "ttftSteps": self.stats_ttft_steps,
                    "decodeMs": self.stats_decode_ms,
                    "decodeTokens": self.stats_decode_tokens,
                }),
            );
        }
        if mask & DIRTY_TITLE != 0 {
            map.insert("title".into(), self.title_current.clone());
        }
        if mask & DIRTY_OUTLINE != 0 {
            map.insert("turnOutline".into(), Value::Array(self.turn_outline.clone()));
        }
        if mask & DIRTY_TOKENS != 0 {
            map.insert(
                "tokenUsage".into(),
                json!({
                    "uncachedInputTokens": self.uncached_input_tokens,
                    "outputTokens": self.output_tokens,
                    "cacheReadTokens": self.cache_read_tokens,
                    "cacheWriteTokens": self.cache_write_tokens,
                }),
            );
            map.insert("contextPressure".into(), self.context_pressure_value());
            map.insert(
                "contextBreakdown".into(),
                json!({
                    "systemTokens": 0,
                    "toolsTokens": 0,
                    "messageTokens": self.uncached_input_tokens + self.output_tokens,
                }),
            );
        }
        if mask & DIRTY_STATIC != 0 {
            map.insert("subagentCatalog".into(), json!([]));
            map.insert("subagent".into(), Value::Null);
            map.insert(
                "userQuestions".into(),
                json!({ "active": [], "settled": [] }),
            );
            map.insert("todos".into(), Value::Null);
            map.insert(
                "imageLimits".into(),
                json!({
                    "maxImageBytes": 26_214_400,
                    "maxTotalImageBytes": 209_715_200,
                    "maxMessageImageBytes": 209_715_200,
                    "maxImagesPerMessage": 20,
                    "maxImagePixels": 67_108_864,
                    "maxImageDimension": 16_384,
                    "mediaTypes": ["image/png", "image/jpeg", "image/webp", "image/gif"],
                }),
            );
            map.insert("conversationContinuation".into(), Value::Null);
        }
    }

    fn summary_projection_values(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert(
            "modelSelection".into(),
            json!({
                "lastUsed": self.model_last_used,
                "next": self.model_next,
            }),
        );
        out.insert("agentPreset".into(), json!(self.agent_preset));
        out.insert("goal".into(), self.goal_current.clone());
        out.insert(
            "plan".into(),
            json!({ "active": self.plan_active, "pending": false }),
        );
        out.insert("title".into(), self.title_current.clone());
        out.insert(
            "tokenUsage".into(),
            json!({
                "uncachedInputTokens": self.uncached_input_tokens,
                "outputTokens": self.output_tokens,
                "cacheReadTokens": self.cache_read_tokens,
                "cacheWriteTokens": self.cache_write_tokens,
            }),
        );
        out.insert(
            "userQuestions".into(),
            json!({ "active": [], "settled": [] }),
        );
        let _ = SUMMARY_KEYS;
        out
    }

    fn queue_items_json(&self) -> Vec<Value> {
        let mut next_turn = Vec::new();
        let mut next_step = Vec::new();
        for id in &self.inbox_order {
            if let Some(entry) = self.inbox.get(id) {
                let mut row = json!({
                    "id": entry.id,
                    "placement": if entry.target == "next-step" {
                        if entry.source_kind == "user" { "steering" } else { "context" }
                    } else {
                        "queued"
                    },
                    "content": entry.content,
                });
                if let Some(rpc_id) = &entry.rpc_id {
                    row["rpcId"] = json!(rpc_id);
                }
                if entry.target == "next-step" {
                    next_step.push(row);
                } else {
                    next_turn.push(row);
                }
            }
        }
        next_turn.extend(next_step);
        next_turn
    }

    pub(crate) fn push_custom_event(
        &mut self,
        event_type: &str,
        time: u64,
        data: Value,
    ) -> usize {
        self.push_event(event_type, time, data, None, None)
    }

    pub(crate) fn init_published_proj_if_empty(&mut self) {
        if self.published_proj.is_empty() {
            let init_seq = self.cursor();
            for (k, v) in self.projection_values() {
                self.published_proj.insert(k, (init_seq, v));
            }
            self.dirty_projections = 0;
        }
    }

    pub(crate) fn drain_dirty_projection_frame(&mut self, session_id: &str) -> Option<Value> {
        let after_cursor = self.cursor();
        let dirty = self.dirty_projections;
        if after_cursor < 0 || dirty == 0 {
            return None;
        }
        let mut selected = Map::new();
        self.populate_selected_projections(&mut selected, dirty);
        self.dirty_projections = 0;
        let mut changes = Vec::new();
        for (k, v) in selected {
            let should_emit = match self.published_proj.get(&k) {
                None => true,
                Some((prev_seq, prev_val)) => prev_val != &v && after_cursor > *prev_seq,
            };
            if should_emit {
                self.published_proj
                    .insert(k.clone(), (after_cursor, v.clone()));
                changes.push(json!({ "key": k, "val": v }));
            }
        }
        (!changes.is_empty()).then(|| {
            json!({
                "type": "projection",
                "sessionId": session_id,
                "seq": after_cursor,
                "changes": changes,
            })
        })
    }

    pub(crate) fn apply_projection_snapshot(
        &mut self,
        snap: &SessionProjectionSnapshot,
        time: u64,
        push_domain_events: bool,
    ) {
        if let Some(preset) = snap.selected_preset()
            && preset.as_str() != self.agent_preset
        {
            self.agent_preset = preset.as_str().to_owned();
            self.dirty_projections |= DIRTY_PRESET;
            if push_domain_events {
                self.push_event(
                    "agent-preset/selected",
                    time,
                    json!({ "agentPreset": self.agent_preset }),
                    None,
                    None,
                );
            }
        }
        for entry in snap.entries() {
            let Some(view) = entry.view() else {
                continue;
            };
            let val = view.value();
            match entry.producer().as_str() {
                rsi_agent_model_selection::VIEW => {
                    if let Ok(sel) = serde_json::from_value::<ModelSelection>(val.clone()) {
                        let wire = model_selection_to_wire(&sel);
                        if self.model_next != wire {
                            self.model_next = wire.clone();
                            self.dirty_projections |= DIRTY_MODEL;
                            if push_domain_events {
                                self.push_event("model/selection", time, wire, None, None);
                            }
                        }
                    }
                }
                SessionPermission::VIEW => {
                    if let Some(preset) = val
                        .get("preset")
                        .and_then(Value::as_str)
                        .or_else(|| val.get("sandbox").and_then(Value::as_str))
                    {
                        let next = json!(preset);
                        if self.permissions_current != next {
                            self.permissions_current = next;
                            self.dirty_projections |= DIRTY_PERMISSIONS;
                            if push_domain_events {
                                self.push_event(
                                    "permission/preset",
                                    time,
                                    json!({ "preset": preset }),
                                    None,
                                    None,
                                );
                            }
                        }
                    }
                }
                PLAN_POLICY_VIEW => {
                    if let Some(enabled) = val.get("enabled").and_then(Value::as_bool)
                        && self.plan_active != enabled
                    {
                        self.plan_active = enabled;
                        self.dirty_projections |= DIRTY_PLAN;
                        if push_domain_events {
                            self.push_event(
                                "plan/mode",
                                time,
                                json!({ "active": enabled }),
                                None,
                                None,
                            );
                        }
                    }
                }
                rsi_agent_goal::GOAL_PROJECTION => {
                    if let Ok(goal_state) =
                        serde_json::from_value::<rsi_agent_goal::GoalState>(val.clone())
                    {
                        let rev = match snap.cursor() {
                            ProjectionCursor::Draft { revision } => revision,
                            ProjectionCursor::Durable { control_seq, .. } => control_seq,
                        };
                        let next_goal = goal_state_to_wire(goal_state, rev, time);
                        if self.goal_current != next_goal {
                            self.goal_current = next_goal;
                            self.dirty_projections |= DIRTY_GOAL;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn push_event(
        &mut self,
        event_type: &str,
        time: u64,
        data: Value,
        surface_op: Option<Value>,
        source_seqs: Option<Vec<usize>>,
    ) -> usize {
        let seq = self.events.len();
        let mut ev = json!({
            "type": event_type,
            "seq": seq,
            "time": time,
            "data": data,
        });
        if let Some(op) = surface_op {
            if op == json!("append") {
                self.surface_nodes.push(seq);
            } else if let Some(start_seq) = op.get("startSeq").and_then(Value::as_u64)
                && let Some(end_seq) = op.get("endSeq").and_then(Value::as_u64)
                && let Some(s_idx) = self.surface_nodes.iter().position(|&n| n == start_seq as usize)
                && let Some(e_idx) = self.surface_nodes.iter().position(|&n| n == end_seq as usize)
                && s_idx <= e_idx
            {
                self.surface_nodes.splice(s_idx..=e_idx, [seq]);
            }
            ev["surfaceOp"] = op;
        }
        if let Some(srcs) = source_seqs
            && !srcs.is_empty()
        {
            ev["sourceEventSeqs"] = json!(srcs);
        }
        if time > self.updated_at_ms {
            self.updated_at_ms = time;
        }
        self.events.push(ev);
        seq
    }

    fn ensure_system_head(&mut self, time: u64) {
        if self.surface_nodes.is_empty() {
            let id = format!("rsi:{}:system", self.session_id);
            let turn = self.turn;
            let step = self.step;
            self.push_event(
                "system/message",
                time,
                json!({
                    "turn": turn,
                    "step": step,
                    "message": {
                        "id": id,
                        "role": "system",
                        "source": { "kind": "system-prompt" },
                        "content": [],
                    }
                }),
                Some(json!("append")),
                None,
            );
        }
    }

    fn close_step_if_open(&mut self, time: u64) {
        if self.step_open {
            let turn = self.turn;
            let step = self.step;
            self.push_event(
                "step/end",
                time,
                json!({ "turn": turn, "step": step }),
                None,
                None,
            );
            self.step_open = false;
        }
    }

    fn remove_inbox_entry(
        &mut self,
        id: &str,
        time: u64,
        canceled: bool,
        keep_order_slot_for: Option<&str>,
    ) {
        self.dirty_projections |= DIRTY_INBOX;
        let pred_slot = self.inbox.get(id).map(|e| e.slot_id.clone());
        if let (Some(slot), Some(succ)) = (pred_slot, keep_order_slot_for)
            && let Some(succ_entry) = self.inbox.get_mut(succ)
        {
            // Preserve the original `QueueSlotId` across `MessageSuccessor` replacements (`R16`).
            succ_entry.slot_id = slot;
        }

        let Some(entry) = self.inbox.get(id) else {
            if let Some(succ) = keep_order_slot_for
                && let Some(pos) = self.inbox_order.iter().position(|x| x == id)
            {
                self.inbox_order[pos] = succ.to_owned();
                dedup_inbox_order(&mut self.inbox_order);
            } else {
                self.inbox_order.retain(|x| x != id);
            }
            return;
        };
        let target = entry.target;
        let emitted_splice = entry.emitted_splice;
        let start = self
            .inbox_order
            .iter()
            .take_while(|oid| oid.as_str() != id)
            .filter(|oid| {
                self.inbox
                    .get(*oid)
                    .is_some_and(|e| e.target == target && e.emitted_splice)
            })
            .count();
        self.inbox.remove(id);
        if let Some(succ) = keep_order_slot_for
            && let Some(pos) = self.inbox_order.iter().position(|x| x == id)
        {
            self.inbox_order[pos] = succ.to_owned();
            dedup_inbox_order(&mut self.inbox_order);
        } else {
            self.inbox_order.retain(|x| x != id);
        }
        if emitted_splice {
            let mut data = json!({
                "target": target,
                "start": start,
                "removedCount": 1,
                "inserted": [],
            });
            if canceled {
                data["outcome"] = json!("canceled");
            }
            self.push_event("agent/inbox/spliced", time, data, None, None);
        }
    }

    fn enqueue_or_apply_control(&mut self, fact_cursor: u64, record: AgentControlRecord) {
        if record.seq() <= self.control_cursor {
            return;
        }
        if fact_cursor <= self.fact_cursor {
            self.apply_control(&record);
        } else {
            self.pending_controls.push((fact_cursor, record));
            self.pending_controls
                .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.seq().cmp(&b.1.seq())));
        }
    }

    fn flush_ready_controls(&mut self) {
        while let Some((fc, _)) = self.pending_controls.first() {
            if *fc > self.fact_cursor {
                break;
            }
            let (_, rec) = self.pending_controls.remove(0);
            self.apply_control(&rec);
        }
    }

    fn apply_control(&mut self, record: &AgentControlRecord) {
        if record.seq() <= self.control_cursor {
            return;
        }
        self.control_cursor = record.seq();
        let time = record.timestamp_ms();
        match record.body() {
            AgentControlRecordBody::WorkingDirectoryChanged { cwd } => {
                self.cwd.clone_from(cwd);
                self.dirty_projections |= DIRTY_CWD;
                self.push_event(
                    "working-directory/change",
                    time,
                    json!({ "cwd": cwd }),
                    None,
                    None,
                );
            }
            AgentControlRecordBody::MessageAccepted {
                message, target, ..
            } => {
                self.dirty_projections |= DIRTY_INBOX;
                let (wire_id, wire_source, source_kind, rpc_id) =
                    extract_agent_message_source(&self.session_id, message);
                let content = convert_agent_content(&message.content);
                let id = message.message_id.as_str().to_owned();
                let initial_slot = QueueSlot::initial(&message.message_id, time.max(1), record.seq()).id;
                let tgt = match target {
                    MessageTarget::NextStep => "next-step",
                    MessageTarget::NextTurn => "next-turn",
                };
                if !self.inbox_order.iter().any(|x| x == &id) {
                    self.inbox_order.push(id.clone());
                }
                let should_splice =
                    tgt == "next-step" || self.turn_id.is_some() || !self.inbox.is_empty();
                let entry = PendingQueueEntry {
                    id: id.clone(),
                    slot_id: initial_slot,
                    wire_id,
                    wire_source,
                    target: tgt,
                    rpc_id,
                    source_kind,
                    content,
                    emitted_splice: should_splice,
                    waking_idle: !should_splice,
                };
                if should_splice {
                    let inserted_msg = inbox_entry_wire(&entry);
                    let start = self
                        .inbox_order
                        .iter()
                        .take_while(|oid| oid.as_str() != id)
                        .filter(|oid| {
                            self.inbox
                                .get(*oid)
                                .is_some_and(|e| e.target == tgt && e.emitted_splice)
                        })
                        .count();
                    self.inbox.insert(id, entry);
                    self.push_event(
                        "agent/inbox/spliced",
                        time,
                        json!({
                            "target": tgt,
                            "start": start,
                            "inserted": [inserted_msg],
                        }),
                        None,
                        None,
                    );
                } else {
                    self.inbox.insert(id, entry);
                }
            }
            AgentControlRecordBody::MessageSuccessor {
                predecessor_id,
                successor_id,
                ..
            } => {
                self.remove_inbox_entry(
                    predecessor_id.as_str(),
                    time,
                    true,
                    Some(successor_id.as_str()),
                );
            }
            AgentControlRecordBody::MessageClaimed { message_id, .. } => {
                self.remove_inbox_entry(message_id.as_str(), time, false, None);
            }
            AgentControlRecordBody::MessageDiscarded { message_id, .. } => {
                self.remove_inbox_entry(message_id.as_str(), time, true, None);
            }
            AgentControlRecordBody::MessagePromoted { message_id } => {
                let id = message_id.as_str().to_owned();
                if let Some(existing) = self.inbox.get(&id).cloned()
                    && existing.target != "next-turn"
                {
                    self.remove_inbox_entry(&id, time, true, None);
                    let mut promoted = existing;
                    promoted.target = "next-turn";
                    promoted.emitted_splice = true;
                    promoted.waking_idle = false;
                    let inserted_msg = inbox_entry_wire(&promoted);
                    let start = self
                        .inbox_order
                        .iter()
                        .filter(|oid| {
                            self.inbox
                                .get(*oid)
                                .is_some_and(|e| e.target == "next-turn" && e.emitted_splice)
                        })
                        .count();
                    self.inbox_order.push(id.clone());
                    self.inbox.insert(id, promoted);
                    self.dirty_projections |= DIRTY_INBOX;
                    self.push_event(
                        "agent/inbox/spliced",
                        time,
                        json!({
                            "target": "next-turn",
                            "start": start,
                            "inserted": [inserted_msg],
                        }),
                        None,
                        None,
                    );
                }
            }
            AgentControlRecordBody::WorkspaceChangesRecorded { turn_id } => {
                let turn_num = self.turn.max(1);
                let cwd = self.cwd.clone();
                let seq = self.push_event(
                    "workspace/changes",
                    time,
                    json!({ "turn": turn_num }),
                    None,
                    None,
                );
                self.changes_turn_by_seq
                    .insert(seq, (turn_num, turn_id.clone(), cwd));
            }
            AgentControlRecordBody::DomainStateCommitted { commit } => {
                if let DomainMutationSource::Recovery { selection } = commit.source()
                    && let Some(preset) = selection.preset()
                    && preset.as_str() != self.agent_preset
                {
                    self.agent_preset = preset.as_str().to_owned();
                    self.dirty_projections |= DIRTY_PRESET;
                    self.push_event(
                        "agent-preset/selected",
                        time,
                        json!({ "agentPreset": self.agent_preset }),
                        None,
                        None,
                    );
                }
                for update in commit.updates() {
                    let domain_id = update.snapshot().identity().id();
                    if domain_id == rsi_agent_model_selection::DOMAIN {
                        if let Ok(sel) = rsi_agent_model_selection::resolve_selection(
                            &self.header,
                            Some(update.snapshot()),
                            None,
                        ) {
                            let wire = model_selection_to_wire(&sel);
                            if self.model_next != wire {
                                self.model_next = wire.clone();
                                self.dirty_projections |= DIRTY_MODEL;
                                self.push_event("model/selection", time, wire, None, None);
                            }
                        }
                    } else if domain_id == SessionPermission::DOMAIN {
                        if let Ok(Some(perm)) = SessionPermission::from_snapshot(update.snapshot())
                        {
                            let next = json!(perm.preset);
                            if self.permissions_current != next {
                                self.permissions_current = next;
                                self.dirty_projections |= DIRTY_PERMISSIONS;
                                self.push_event(
                                    "permission/preset",
                                    time,
                                    json!({ "preset": perm.preset }),
                                    None,
                                    None,
                                );
                            }
                        }
                    } else if domain_id == PLAN_POLICY_DOMAIN {
                        let raw = update.snapshot().state().value();
                        let active = raw
                            .as_bool()
                            .or_else(|| raw.get("active").and_then(Value::as_bool))
                            .unwrap_or(false);
                        if self.plan_active != active {
                            self.plan_active = active;
                            self.dirty_projections |= DIRTY_PLAN;
                            self.push_event(
                                "plan/mode",
                                time,
                                json!({ "active": active }),
                                None,
                                None,
                            );
                        }
                    } else if domain_id == rsi_agent_goal::GOAL_DOMAIN
                        && let Ok(goal_state) = rsi_agent_goal::GoalState::decode(update.snapshot())
                    {
                        let next_goal = goal_state_to_wire(goal_state, record.seq(), time);
                        if self.goal_current != next_goal {
                            self.goal_current = next_goal;
                            self.dirty_projections |= DIRTY_GOAL;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)]
    fn apply_fact(&mut self, fact: &SessionFact) {
        if fact.seq() <= self.fact_cursor {
            return;
        }
        self.fact_cursor = fact.seq();
        let time = fact.timestamp_ms();
        match fact.body() {
            SessionFactBody::TurnAccepted { turn_id, text, .. } => {
                self.open_turn_if_needed(turn_id, fact.seq(), time);
                let msg = json!({
                    "id": format!("rsi:{}:input:{}", self.session_id, fact.seq()),
                    "role": "user",
                    "source": { "kind": "user", "rpcId": format!("turn-{}", fact.seq()) },
                    "content": [{ "type": "text", "text": text }],
                });
                self.claimed_inputs.push(ClaimedInputFact {
                    fact_seq: fact.seq(),
                    messages: vec![msg],
                });
            }
            SessionFactBody::MessageTurnAccepted {
                turn_id,
                message_ids,
                ..
            } => {
                for mid in message_ids {
                    self.remove_inbox_entry(mid.as_str(), time, false, None);
                }
                self.open_turn_if_needed(turn_id, fact.seq(), time);
            }
            SessionFactBody::StepStarted { turn_id, step_id } => {
                self.open_turn_if_needed(turn_id, fact.seq(), time);
                self.step_id = Some(step_id.as_str().to_owned());
            }
            SessionFactBody::InputMessageClaimed {
                source, content, ..
            } => {
                if let Some(mid) = input_source_message_id(source) {
                    self.remove_inbox_entry(mid, time, false, None);
                }
                let msg =
                    build_claimed_input_message(&self.session_id, fact.seq(), source, content);
                self.claimed_inputs.push(ClaimedInputFact {
                    fact_seq: fact.seq(),
                    messages: vec![msg],
                });
            }
            SessionFactBody::ToolContextsClaimed { messages, .. } => {
                let mut list = Vec::with_capacity(messages.len());
                for item in messages {
                    let blocks: Vec<Value> = item
                        .message
                        .text
                        .iter()
                        .map(|t| json!({ "type": "text", "text": t }))
                        .collect();
                    list.push(json!({
                        "id": item.message.id,
                        "role": "user",
                        "source": item.message.source,
                        "content": blocks,
                    }));
                }
                self.claimed_inputs.push(ClaimedInputFact {
                    fact_seq: fact.seq(),
                    messages: list,
                });
            }
            SessionFactBody::StepInputsPrepared {
                turn_id,
                step_id,
                decision,
            } => {
                if self.turn_id.as_deref() != Some(turn_id.as_str()) {
                    self.open_turn_if_needed(turn_id, fact.seq(), time);
                }
                self.step_id = Some(step_id.as_str().to_owned());
                let prepared = resolve_step_inputs(
                    &self.session_id,
                    fact.seq(),
                    &self.claimed_inputs,
                    decision,
                );
                if let Some(messages) = prepared
                    && (!messages.is_empty() || self.step > 0)
                {
                    self.close_step_if_open(time);
                    self.step += 1;
                    self.stats_steps += 1;
                    self.dirty_projections |= DIRTY_STATS;
                    self.step_open = true;
                    let turn = self.turn;
                    let step = self.step;
                    self.push_event(
                        "step/start",
                        time,
                        json!({ "turn": turn, "step": step }),
                        None,
                        None,
                    );
                    for msg in messages {
                        self.ensure_system_head(time);
                        let role = msg
                            .get("role")
                            .and_then(Value::as_str)
                            .unwrap_or("user")
                            .to_owned();
                        if role == "user" {
                            let preview = extract_text_preview(&msg);
                            let seq = self.push_event(
                                "user/message",
                                time,
                                msg,
                                Some(json!("append")),
                                None,
                            );
                            if self.current_turn_prompt.is_none() && !preview.is_empty() {
                                self.current_turn_prompt = Some((seq, preview.clone()));
                                if !self.title_is_custom && self.title_current.is_null() {
                                    let auto_title = truncate_chars(&preview, 60);
                                    self.title_current = json!(auto_title);
                                    self.dirty_projections |= DIRTY_TITLE;
                                }
                            }
                        } else {
                            let turn = self.turn;
                            let step = self.step;
                            self.push_event(
                                &format!("{role}/message"),
                                time,
                                json!({ "turn": turn, "step": step, "message": msg }),
                                Some(json!("append")),
                                None,
                            );
                        }
                    }
                }
            }
            SessionFactBody::ModelIntent {
                effect_id,
                snapshot,
                purpose,
                ..
            } => match purpose {
                ModelPurpose::Conversation => {
                    self.active_model = Some(ActiveModelCapture {
                        effect_id: effect_id.as_str().to_owned(),
                        provider: snapshot.deployment_id.clone(),
                        model: snapshot.model.clone(),
                        started_at_ms: None,
                    });
                }
                ModelPurpose::ContextCompaction { .. } => {
                    let cid = effect_id.as_str().to_owned();
                    let turn = self.turn;
                    let start_seq = self.push_event(
                        "compaction/start",
                        time,
                        json!({ "compactionId": cid, "turn": turn }),
                        None,
                        None,
                    );
                    self.pending_compaction = Some((cid, Some(turn), None, start_seq as u64));
                }
            },
            SessionFactBody::ModelStarted { effect_id, .. } => {
                if let Some(active) = &mut self.active_model
                    && active.effect_id == effect_id.as_str()
                {
                    active.started_at_ms = Some(time);
                }
            }
            SessionFactBody::ModelAttemptSettled {
                effect_id,
                attempt,
                purpose,
                ..
            } => match purpose {
                ModelEventPurpose::Conversation => {
                    let capture = self.active_model.take().unwrap_or(ActiveModelCapture {
                        effect_id: effect_id.as_str().to_owned(),
                        provider: "deepseek".into(),
                        model: "deepseek-chat".into(),
                        started_at_ms: Some(time),
                    });
                    let started_at = capture.started_at_ms.unwrap_or(time);
                    let duration_ms = time.saturating_sub(started_at);
                    self.stats_llm_ms = self.stats_llm_ms.saturating_add(duration_ms);
                    self.dirty_projections |= DIRTY_STATS | DIRTY_MODEL;
                    let assembled = assemble_attempt_log(attempt, started_at);
                    if let Some(ttft) = assembled.ttft_ms {
                        self.stats_ttft_ms = self.stats_ttft_ms.saturating_add(ttft);
                        self.stats_ttft_steps += 1;
                    }
                    if let Some(usage) = &assembled.usage_raw {
                        let cached = usage
                            .cache_read_tokens()
                            .unwrap_or(0)
                            .saturating_add(usage.cache_write_tokens().unwrap_or(0));
                        let uncached = usage.input_tokens().saturating_sub(cached);
                        self.uncached_input_tokens =
                            self.uncached_input_tokens.saturating_add(uncached);
                        self.output_tokens =
                            self.output_tokens.saturating_add(usage.output_tokens());
                        self.cache_read_tokens = self
                            .cache_read_tokens
                            .saturating_add(usage.cache_read_tokens().unwrap_or(0));
                        self.cache_write_tokens = self
                            .cache_write_tokens
                            .saturating_add(usage.cache_write_tokens().unwrap_or(0));
                        self.last_total_tokens =
                            usage.input_tokens().saturating_add(usage.output_tokens());
                        self.stats_decode_tokens = self
                            .stats_decode_tokens
                            .saturating_add(usage.output_tokens());
                        self.stats_decode_ms = self.stats_decode_ms.saturating_add(
                            duration_ms.saturating_sub(assembled.ttft_ms.unwrap_or(0)),
                        );
                        self.dirty_projections |= DIRTY_TOKENS;
                    }
                    self.model_last_used = json!({
                        "provider": capture.provider,
                        "model": capture.model,
                    });
                    let partial = matches!(
                        assembled.finish_kind.as_str(),
                        "error" | "aborted" | "max-tokens"
                    );
                    let turn = self.turn;
                    let step = self.step;
                    if !partial || (attempt.retain_context() && !assembled.blocks.is_empty()) {
                        let mut data = json!({
                            "turn": turn,
                            "step": step,
                            "stream": assembled.stream_snapshot,
                            "message": {
                                "id": format!("rsi:{}:model:{}", self.session_id, effect_id),
                                "role": "assistant",
                                "source": {
                                    "kind": "model",
                                    "provider": capture.provider,
                                    "model": capture.model,
                                },
                                "content": assembled.blocks,
                            }
                        });
                        if let Some(u) = assembled.usage_wire {
                            data["usage"] = u;
                        }
                        if partial {
                            data["interrupted"] = json!(true);
                        }
                        self.ensure_system_head(time);
                        let response_preview = extract_blocks_text(&assembled.blocks);
                        self.push_event(
                            "assistant/message",
                            time,
                            data,
                            Some(json!("append")),
                            None,
                        );
                        if !response_preview.is_empty()
                            && let Some((prompt_seq, prompt_text)) = &self.current_turn_prompt
                        {
                            let entry = json!({
                                "turn": turn,
                                "seq": *prompt_seq,
                                "prompt": truncate_chars(prompt_text, 120),
                                "response": truncate_chars(&response_preview, 120),
                            });
                            if let Some(last) = self.turn_outline.last_mut()
                                && last.get("turn").and_then(Value::as_u64) == Some(turn)
                            {
                                *last = entry;
                            } else {
                                self.turn_outline.push(entry);
                            }
                            self.dirty_projections |= DIRTY_OUTLINE;
                        }
                        if assembled.finish_kind != "max-tokens" {
                            for (call_id, name, args_str) in assembled.tool_calls {
                                self.pending_calls.push(PendingToolCall {
                                    id: call_id,
                                    name,
                                    arguments: args_str,
                                    model_effect: effect_id.as_str().to_owned(),
                                    tool_effect: None,
                                    call_seq: None,
                                    started: false,
                                    turn,
                                    step,
                                });
                            }
                        }
                        if assembled.finish_kind == "max-tokens"
                            || (!partial && self.pending_calls.is_empty())
                        {
                            self.close_step_if_open(time);
                        }
                    } else {
                        self.push_event(
                            "assistant/attempt",
                            time,
                            json!({
                                "turn": turn,
                                "step": step,
                                "stream": assembled.stream_snapshot,
                            }),
                            None,
                            None,
                        );
                    }
                }
                ModelEventPurpose::ContextCompaction => {
                    let assembled = assemble_attempt_log(attempt, time);
                    let text = extract_blocks_text(&assembled.blocks);
                    self.compaction_settlement = Some((
                        effect_id.as_str().to_owned(),
                        "deepseek".into(),
                        "deepseek-chat".into(),
                        vec![json!({ "type": "text", "text": text })],
                        assembled.usage_wire,
                    ));
                }
            },
            SessionFactBody::ManualCompaction {
                command_id,
                effect_id,
                event,
            } => match event {
                ManualCompactionEvent::Prepared(prepared) => {
                    let cid = effect_id.as_str().to_owned();
                    let cmd_id = command_id.as_str().to_owned();
                    self.push_event(
                        "command/run",
                        time,
                        json!({
                            "commandId": cmd_id,
                            "name": "compact",
                            "source": { "kind": "user" },
                        }),
                        None,
                        None,
                    );
                    let start_seq = self.push_event(
                        "compaction/start",
                        time,
                        json!({
                            "compactionId": cid,
                            "turn": Value::Null,
                            "sourceCommandId": cmd_id,
                        }),
                        None,
                        None,
                    );
                    self.pending_compaction = Some((cid, None, Some(cmd_id), start_seq as u64));
                    let _ = prepared;
                }
                ManualCompactionEvent::Settled { attempt } => {
                    let assembled = assemble_attempt_log(attempt, time);
                    let text = extract_blocks_text(&assembled.blocks);
                    self.compaction_settlement = Some((
                        effect_id.as_str().to_owned(),
                        "deepseek".into(),
                        "deepseek-chat".into(),
                        vec![json!({ "type": "text", "text": text })],
                        assembled.usage_wire,
                    ));
                }
                ManualCompactionEvent::Installed => {
                    self.finish_compaction_install(effect_id.as_str(), time);
                }
                ManualCompactionEvent::Started => {}
            },
            SessionFactBody::ContextCompactionInstalled { effect_id, .. } => {
                self.finish_compaction_install(effect_id.as_str(), time);
            }
            SessionFactBody::PluginContextCompacted {
                effect_id,
                checkpoint,
                ..
            } => {
                let cid = effect_id.as_str();
                let turn = self.turn;
                self.push_event(
                    "compaction/start",
                    time,
                    json!({ "compactionId": cid, "turn": turn }),
                    None,
                    None,
                );
                let text_blocks: Vec<Value> = checkpoint
                    .message
                    .content()
                    .iter()
                    .filter_map(|b| match b {
                        rsi_ai_protocol::MessageContent::Text { text } => {
                            Some(json!({ "type": "text", "text": text }))
                        }
                        _ => None,
                    })
                    .collect();
                self.push_event(
                    "compaction/summary",
                    time,
                    json!({
                        "compactionId": cid,
                        "summary": text_blocks,
                        "shadowedRange": { "start": 0, "end": 0 },
                        "shadowedSeqs": [],
                        "shadowedTokenCount": 0,
                        "provider": "",
                        "model": "",
                    }),
                    None,
                    None,
                );
                self.push_event(
                    "compaction/end",
                    time,
                    json!({ "compactionId": cid, "turn": turn }),
                    None,
                    None,
                );
            }
            SessionFactBody::ToolIntent {
                effect_id,
                origin,
                identity,
                arguments,
                ..
            } => {
                if let ToolOrigin::Model {
                    effect_id: model_eff,
                } = origin
                    && let Some(pos) = self.pending_calls.iter().position(|c| {
                        c.id == identity.call_id() && c.model_effect == model_eff.as_str()
                    })
                {
                    let call_turn = self.pending_calls[pos].turn;
                    let call_step = self.pending_calls[pos].step;
                    let call_id = self.pending_calls[pos].id.clone();
                    let call_name = self.pending_calls[pos].name.clone();
                    let args_raw = if self.pending_calls[pos].arguments.is_empty() {
                        serde_json::to_string(arguments).unwrap_or_else(|_| "{}".into())
                    } else {
                        self.pending_calls[pos].arguments.clone()
                    };
                    let call_seq = self.push_event(
                        "tool/call",
                        time,
                        json!({
                            "turn": call_turn,
                            "step": call_step,
                            "callId": call_id,
                            "name": call_name,
                            "arguments": args_raw,
                        }),
                        None,
                        None,
                    );
                    self.pending_calls[pos].tool_effect = Some(effect_id.as_str().to_owned());
                    self.pending_calls[pos].call_seq = Some(call_seq);
                }
            }
            SessionFactBody::ToolStarted { effect_id, .. } => {
                self.tool_started_at
                    .insert(effect_id.as_str().to_owned(), time);
                if let Some(call) = self
                    .pending_calls
                    .iter_mut()
                    .find(|c| c.tool_effect.as_deref() == Some(effect_id.as_str()))
                {
                    call.started = true;
                }
            }
            SessionFactBody::ToolRejected {
                origin,
                identity,
                arguments,
                rejection,
                ..
            } => {
                if let ToolOrigin::Model {
                    effect_id: model_eff,
                } = origin
                    && let Some(pos) = self.pending_calls.iter().position(|c| {
                        c.id == identity.call_id() && c.model_effect == model_eff.as_str()
                    })
                {
                    let call = self.pending_calls.remove(pos);
                    let args_raw = if call.arguments.is_empty() {
                        serde_json::to_string(arguments).unwrap_or_else(|_| "{}".into())
                    } else {
                        call.arguments.clone()
                    };
                    let call_seq = call.call_seq.unwrap_or_else(|| {
                        self.push_event(
                            "tool/call",
                            time,
                            json!({
                                "turn": call.turn,
                                "step": call.step,
                                "callId": call.id,
                                "name": call.name,
                                "arguments": args_raw,
                            }),
                            None,
                            None,
                        )
                    });
                    let reason_text = match rejection {
                        ToolRejection::PolicyDenied { reason, .. } => reason.clone(),
                        ToolRejection::ApprovalDenied { outcome } => outcome
                            .reason
                            .clone()
                            .map_or_else(
                                || {
                                    "Live approval denied the Tool call; it was not executed."
                                        .into()
                                },
                                |r| format!("Live approval denied the Tool call: {r}"),
                            ),
                    };
                    self.push_event(
                        "tool/result",
                        time,
                        json!({
                            "turn": call.turn,
                            "step": call.step,
                            "message": {
                                "id": format!("rsi:{}:result:{}:{}", self.session_id, call.model_effect, call.id),
                                "role": "tool",
                                "toolCallId": call.id,
                                "source": { "kind": "tool", "callId": call.id },
                                "content": [{ "type": "text", "text": reason_text }],
                                "isError": true,
                            },
                            "error": {
                                "name": "ToolNotStartedError",
                                "code": "TOOL_NOT_STARTED",
                                "reason": reason_text,
                            }
                        }),
                        Some(json!("append")),
                        Some(vec![call_seq]),
                    );
                    if self.pending_calls.is_empty() {
                        self.close_step_if_open(time);
                    }
                }
            }
            SessionFactBody::ToolResult {
                effect_id, result, ..
            } => {
                if let Some(started_at) = self.tool_started_at.remove(effect_id.as_str()) {
                    self.stats_tool_ms =
                        self.stats_tool_ms.saturating_add(time.saturating_sub(started_at));
                    self.dirty_projections |= DIRTY_STATS;
                }
                if let Some(pos) = self
                    .pending_calls
                    .iter()
                    .position(|c| c.tool_effect.as_deref() == Some(effect_id.as_str()))
                {
                    let call = self.pending_calls.remove(pos);
                    let call_seq = call.call_seq.unwrap_or_else(|| {
                        self.push_event(
                            "tool/call",
                            time,
                            json!({
                                "turn": call.turn,
                                "step": call.step,
                                "callId": call.id,
                                "name": call.name,
                                "arguments": call.arguments,
                            }),
                            None,
                            None,
                        )
                    });
                    let content = if result.content.is_empty() {
                        vec![json!({
                            "type": "text",
                            "text": serde_json::to_string(&result.value).unwrap_or_default(),
                        })]
                    } else {
                        result
                            .content
                            .iter()
                            .map(|c| match c {
                                ToolContent::Text { text } => {
                                    json!({ "type": "text", "text": text })
                                }
                                ToolContent::Image { media } => json!({
                                    "type": "image",
                                    "attachment": {
                                        "attachmentId": format!("sha256:{}", media.id.as_str()),
                                        "mediaType": media.mime,
                                        "bytes": media.bytes,
                                        "width": media.width,
                                        "height": media.height,
                                    }
                                }),
                            })
                            .collect()
                    };
                    let mut data = json!({
                        "turn": call.turn,
                        "step": call.step,
                        "message": {
                            "id": format!("rsi:{}:result:{}:{}", self.session_id, call.model_effect, call.id),
                            "role": "tool",
                            "toolCallId": call.id,
                            "source": { "kind": "tool", "callId": call.id },
                            "content": content,
                            "isError": result.is_error,
                        }
                    });
                    if let Some(dsh_meta) = result.metadata.as_ref().and_then(|m| m.get("dsh")) {
                        if let Some(err) = dsh_meta.get("error")
                            && result.is_error
                        {
                            data["error"] = err.clone();
                        }
                        if let Some(meta) = dsh_meta.get("meta") {
                            data["meta"] = meta.clone();
                        }
                    }
                    self.push_event(
                        "tool/result",
                        time,
                        data,
                        Some(json!("append")),
                        Some(vec![call_seq]),
                    );
                    if call.name == "present"
                        && !result.is_error
                        && let Some(files) = result.value.get("files").and_then(Value::as_array)
                    {
                        self.push_event(
                            "deliverables/presented",
                            time,
                            json!({
                                "turn": call.turn,
                                "callId": call.id,
                                "files": files,
                            }),
                            None,
                            None,
                        );
                    }
                    if self.pending_calls.is_empty() {
                        self.close_step_if_open(time);
                    }
                }
            }
            SessionFactBody::ToolCallsSuperseded {
                source_model_effect_id,
                ..
            } => {
                let mut remaining = Vec::new();
                let mut superseded = Vec::new();
                for call in self.pending_calls.drain(..) {
                    if call.model_effect == source_model_effect_id.as_str()
                        && call.tool_effect.is_none()
                    {
                        superseded.push(call);
                    } else {
                        remaining.push(call);
                    }
                }
                self.pending_calls = remaining;
                for call in superseded {
                    self.synthesize_unfinished_tool(call, time, true);
                }
                if self.pending_calls.is_empty() {
                    self.close_step_if_open(time);
                }
            }
            SessionFactBody::StepEnded { turn_id, .. } => {
                if self.turn_id.as_deref() == Some(turn_id.as_str()) {
                    self.close_step_if_open(time);
                    self.step_id = None;
                }
            }
            SessionFactBody::CancelRequested { turn_id, reason } => {
                if self.turn_id.as_deref() == Some(turn_id.as_str())
                    && let Some(CancelReason::Agent(cause)) = reason
                {
                    self.cancel_cause = Some(match cause {
                        AgentCancelCause::User => json!({ "kind": "user" }),
                        AgentCancelCause::Parent => json!({ "kind": "parent" }),
                        AgentCancelCause::Disposed => json!({ "kind": "disposed" }),
                        AgentCancelCause::Hook { reason } => {
                            json!({ "kind": "hook", "reason": reason })
                        }
                    });
                }
            }
            SessionFactBody::TurnTerminal {
                turn_id, outcome, ..
            } => {
                if self.turn_id.as_deref() == Some(turn_id.as_str()) {
                    self.dirty_projections |= DIRTY_INBOX;
                    self.claimed_inputs.clear();
                    let unfinished: Vec<_> = self.pending_calls.drain(..).collect();
                    for call in unfinished {
                        self.synthesize_unfinished_tool(call, time, false);
                    }
                    self.close_step_if_open(time);
                    let cancel_cause = self
                        .cancel_cause
                        .take()
                        .unwrap_or_else(|| json!({ "kind": "user" }));
                    let reason = match outcome {
                        TurnOutcome::Completed => json!({ "kind": "completed" }),
                        TurnOutcome::Blocked => json!({ "kind": "blocked" }),
                        TurnOutcome::Cancelled => {
                            json!({ "kind": "aborted", "reason": cancel_cause })
                        }
                        TurnOutcome::Interrupted { .. } => json!({ "kind": "interrupted" }),
                        TurnOutcome::MaxTokens => json!({ "kind": "max-tokens" }),
                        TurnOutcome::Failed { code, message }
                        | TurnOutcome::PartialFailed { code, message, .. } => json!({
                            "kind": "error",
                            "error": { "code": code, "message": message },
                        }),
                    };
                    let turn = self.turn;
                    self.push_event(
                        "turn/end",
                        time,
                        json!({
                            "turn": turn,
                            "reason": reason,
                            "rsi": {
                                "session": self.session_id.as_str(),
                                "fact": fact.seq(),
                                "turn": turn_id.as_str(),
                            }
                        }),
                        None,
                        None,
                    );
                    if let Some((prompt_seq, prompt_text)) = self.current_turn_prompt.take()
                        && !self
                            .turn_outline
                            .iter()
                            .any(|e| e.get("turn").and_then(Value::as_u64) == Some(turn))
                    {
                        self.turn_outline.push(json!({
                            "turn": turn,
                            "seq": prompt_seq,
                            "prompt": truncate_chars(&prompt_text, 120),
                            "response": "",
                        }));
                        self.dirty_projections |= DIRTY_OUTLINE;
                    }
                    self.turn_id = None;
                    self.step_id = None;
                    self.active_model = None;
                }
            }
            _ => {}
        }
        // Apply any controls whose `fact_cursor` is now satisfied (`R18`).
        self.flush_ready_controls();
    }

    fn open_turn_if_needed(&mut self, turn_id: &TurnId, fact_seq: u64, time: u64) {
        if self.turn_id.as_deref() != Some(turn_id.as_str()) {
            self.turn_id = Some(turn_id.as_str().to_owned());
            self.turn += 1;
            self.stats_turns += 1;
            self.dirty_projections |= DIRTY_STATS | DIRTY_INBOX;
            self.step = 0;
            self.current_turn_prompt = None;
            let turn = self.turn;
            let sid = self.session_id.as_str().to_owned();
            self.push_event(
                "turn/start",
                time,
                json!({
                    "turn": turn,
                    "rsi": {
                        "session": sid,
                        "fact": fact_seq,
                        "turn": turn_id.as_str(),
                    }
                }),
                None,
                None,
            );
        }
    }

    fn synthesize_unfinished_tool(&mut self, call: PendingToolCall, time: u64, superseded: bool) {
        let call_seq = call.call_seq.unwrap_or_else(|| {
            self.push_event(
                "tool/call",
                time,
                json!({
                    "turn": call.turn,
                    "step": call.step,
                    "callId": call.id,
                    "name": call.name,
                    "arguments": call.arguments,
                }),
                None,
                None,
            )
        });
        let text = if call.started {
            "The canonical Turn ended without a recorded Tool result. Its external outcome is unknown."
        } else if superseded {
            "New input superseded this Tool call before execution."
        } else {
            "The canonical Turn ended before this Tool call was admitted."
        };
        let (err_name, err_code) = if call.started {
            ("ToolOutcomeUnknownError", "TOOL_OUTCOME_UNKNOWN")
        } else {
            ("ToolNotStartedError", "TOOL_NOT_STARTED")
        };
        self.push_event(
            "tool/result",
            time,
            json!({
                "turn": call.turn,
                "step": call.step,
                "message": {
                    "id": format!("rsi:{}:result:{}:{}", self.session_id, call.model_effect, call.id),
                    "role": "tool",
                    "toolCallId": call.id,
                    "source": { "kind": "tool", "callId": call.id },
                    "content": [{ "type": "text", "text": text }],
                    "isError": true,
                },
                "error": {
                    "name": err_name,
                    "code": err_code,
                    "reason": text,
                },
                "rsi": { "syntheticToolResult": true },
            }),
            Some(json!("append")),
            Some(vec![call_seq]),
        );
    }

    fn finish_compaction_install(&mut self, effect_id: &str, time: u64) {
        let Some((cid, turn_opt, cmd_opt, start_seq)) = self.pending_compaction.take() else {
            return;
        };
        let (_, provider, model, summary_blocks, usage) = self
            .compaction_settlement
            .take()
            .unwrap_or_else(|| {
                (
                    effect_id.to_owned(),
                    "deepseek".into(),
                    "deepseek-chat".into(),
                    vec![json!({ "type": "text", "text": "" })],
                    None,
                )
            });
        let shadowed: Vec<usize> = self
            .surface_nodes
            .iter()
            .copied()
            .filter(|&s| {
                self.events
                    .get(s)
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    != Some("system/message")
            })
            .collect();
        let (range_start, range_end) = match (shadowed.first(), shadowed.last()) {
            (Some(&s), Some(&e)) => (s, e),
            _ => (0, 0),
        };
        let shadowed_bytes: usize = shadowed
            .iter()
            .filter_map(|&s| self.events.get(s))
            .map(estimate_event_text_bytes)
            .sum();
        let shadowed_tokens = shadowed_bytes.div_ceil(4);
        let mut summary_data = json!({
            "compactionId": cid,
            "summary": summary_blocks,
            "shadowedRange": { "start": range_start, "end": range_end },
            "shadowedSeqs": shadowed,
            "shadowedTokenCount": shadowed_tokens,
            "provider": provider,
            "model": model,
        });
        if let Some(cmd) = &cmd_opt {
            summary_data["sourceCommandId"] = json!(cmd);
        }
        if let Some(u) = usage {
            summary_data["usage"] = u;
        }
        let summary_seq = self.push_event("compaction/summary", time, summary_data, None, None);
        if !shadowed.is_empty() {
            let summary_text = extract_blocks_text(&summary_blocks);
            // O(N) dedup via `HashSet` (`S9`).
            let mut src_seqs = Vec::with_capacity(shadowed.len() + 2);
            let mut seen = HashSet::with_capacity(shadowed.len() + 2);
            for s in [start_seq as usize, summary_seq]
                .into_iter()
                .chain(shadowed.iter().copied())
            {
                if seen.insert(s) {
                    src_seqs.push(s);
                }
            }
            let mut cp_source = json!({
                "kind": "compact-checkpoint",
                "compactionId": cid,
            });
            if let Some(cmd) = &cmd_opt {
                cp_source["sourceCommandId"] = json!(cmd);
            }
            self.push_event(
                "user/message",
                time,
                json!({
                    "id": format!("rsi:checkpoint:head:{effect_id}"),
                    "role": "user",
                    "source": cp_source,
                    "content": [{
                        "type": "text",
                        "text": format!("[Internal context summary; source Facts remain authoritative]\n{summary_text}"),
                    }],
                }),
                Some(json!({
                    "op": "replace",
                    "startSeq": range_start,
                    "endSeq": range_end,
                })),
                Some(src_seqs),
            );
        }
        let mut end_data = json!({
            "compactionId": cid,
            "turn": turn_opt,
        });
        if let Some(cmd) = &cmd_opt {
            end_data["sourceCommandId"] = json!(cmd);
        }
        self.push_event("compaction/end", time, end_data, None, None);
        if let Some(cmd) = cmd_opt {
            self.push_event(
                "command/done",
                time,
                json!({
                    "commandId": cmd,
                    "kind": "success",
                    "text": "Conversation context compacted.",
                    "sourceEventSeq": summary_seq,
                }),
                None,
                None,
            );
        }
    }
}

fn dedup_inbox_order(order: &mut Vec<String>) {
    let mut seen = HashSet::with_capacity(order.len());
    order.retain(|id| seen.insert(id.clone()));
}

struct AssembledAttempt {
    stream_snapshot: Vec<Value>,
    blocks: Vec<Value>,
    tool_calls: Vec<(String, String, String)>,
    usage_raw: Option<TokenUsage>,
    usage_wire: Option<Value>,
    finish_kind: String,
    ttft_ms: Option<u64>,
}

fn assemble_attempt_log(attempt: &ModelAttemptLog, started_at: u64) -> AssembledAttempt {
    let mut converter = StreamChunkConverter::new(started_at);
    for item in attempt.events().flatten() {
        converter.accept(item.0, &item.1);
    }
    converter.into_assembled()
}

struct OpenBlockState {
    kind: &'static str,
    text: String,
    id: String,
    name: String,
    arguments: String,
}

struct StreamChunkConverter {
    started_at: u64,
    open: BTreeMap<u32, OpenBlockState>,
    stream_snapshot: Vec<Value>,
    closed_blocks: Vec<Value>,
    tool_calls: Vec<(String, String, String)>,
    usage_raw: Option<TokenUsage>,
    usage_wire: Option<Value>,
    finish_kind: String,
    ttft_ms: Option<u64>,
}

impl StreamChunkConverter {
    fn new(started_at: u64) -> Self {
        Self {
            started_at,
            open: BTreeMap::new(),
            stream_snapshot: Vec::new(),
            closed_blocks: Vec::new(),
            tool_calls: Vec::new(),
            usage_raw: None,
            usage_wire: None,
            finish_kind: "stop".into(),
            ttft_ms: None,
        }
    }

    fn push_chunk(&mut self, time: u64, chunk: Value) -> Value {
        let entry = json!({
            "type": "chunk",
            "time": time,
            "chunk": chunk,
        });
        self.stream_snapshot.push(entry);
        chunk
    }

    fn accept(&mut self, elapsed: u64, event: &LanguageEvent) -> Vec<(u64, Value)> {
        let time = self.started_at.saturating_add(elapsed);
        let mut emitted = Vec::new();
        match event {
            LanguageEvent::ContentStarted { index, content } => {
                if self.ttft_ms.is_none() {
                    self.ttft_ms = Some(elapsed);
                }
                match content {
                    ContentStart::Text => {
                        self.open.insert(
                            *index,
                            OpenBlockState {
                                kind: "text",
                                text: String::new(),
                                id: String::new(),
                                name: String::new(),
                                arguments: String::new(),
                            },
                        );
                        let c = json!({ "type": "block-start", "index": index, "blockType": "text" });
                        self.push_chunk(time, c.clone());
                        emitted.push((time, c));
                    }
                    ContentStart::Reasoning => {
                        self.open.insert(
                            *index,
                            OpenBlockState {
                                kind: "reasoning",
                                text: String::new(),
                                id: String::new(),
                                name: String::new(),
                                arguments: String::new(),
                            },
                        );
                        let c = json!({ "type": "block-start", "index": index, "blockType": "reasoning" });
                        self.push_chunk(time, c.clone());
                        emitted.push((time, c));
                    }
                    ContentStart::ToolCall { id, name, .. } => {
                        self.open.insert(
                            *index,
                            OpenBlockState {
                                kind: "tool-call",
                                text: String::new(),
                                id: id.clone(),
                                name: name.clone(),
                                arguments: String::new(),
                            },
                        );
                        let c1 = json!({ "type": "block-start", "index": index, "blockType": "tool-call" });
                        let c2 = json!({
                            "type": "tool-call-delta",
                            "index": index,
                            "id": id,
                            "name": name,
                            "argumentsDelta": "",
                        });
                        self.push_chunk(time, c1.clone());
                        self.push_chunk(time, c2.clone());
                        emitted.push((time, c1));
                        emitted.push((time, c2));
                    }
                }
            }
            LanguageEvent::ContentDelta { index, delta } => {
                if self.ttft_ms.is_none() {
                    self.ttft_ms = Some(elapsed);
                }
                if let Some(block) = self.open.get_mut(index) {
                    match delta {
                        ContentDelta::Text(val) => {
                            block.text.push_str(val);
                            let c = json!({ "type": "text-delta", "index": index, "text": val });
                            self.push_chunk(time, c.clone());
                            emitted.push((time, c));
                        }
                        ContentDelta::Reasoning(val) => {
                            block.text.push_str(val);
                            let c = json!({ "type": "reasoning-delta", "index": index, "text": val });
                            self.push_chunk(time, c.clone());
                            emitted.push((time, c));
                        }
                        ContentDelta::ToolArguments(val) => {
                            block.arguments.push_str(val);
                            let id = block.id.clone();
                            let c = json!({
                                "type": "tool-call-delta",
                                "index": index,
                                "id": id,
                                "argumentsDelta": val,
                            });
                            self.push_chunk(time, c.clone());
                            emitted.push((time, c));
                        }
                    }
                }
            }
            LanguageEvent::ContentFinished { index } => {
                if let Some(block) = self.open.remove(index) {
                    let closed = if block.kind == "tool-call" {
                        self.tool_calls.push((
                            block.id.clone(),
                            block.name.clone(),
                            block.arguments.clone(),
                        ));
                        json!({
                            "type": "tool-call",
                            "id": block.id,
                            "name": block.name,
                            "arguments": block.arguments,
                        })
                    } else {
                        json!({
                            "type": block.kind,
                            "text": block.text,
                        })
                    };
                    self.closed_blocks.push(closed.clone());
                    let c = json!({
                        "type": "block-end",
                        "index": index,
                        "block": closed,
                    });
                    self.push_chunk(time, c.clone());
                    emitted.push((time, c));
                }
            }
            LanguageEvent::Usage { usage } => {
                let wire = token_usage_to_wire(usage);
                self.usage_raw = Some(*usage);
                self.usage_wire = Some(wire.clone());
                let c = json!({ "type": "usage", "usage": wire });
                self.push_chunk(time, c.clone());
                emitted.push((time, c));
            }
            LanguageEvent::Finished { reason, .. } => {
                let reason_wire = match reason {
                    FinishReason::Stop => {
                        self.finish_kind = "stop".into();
                        json!({ "kind": "stop" })
                    }
                    FinishReason::ToolCalls => {
                        self.finish_kind = "tool-calls".into();
                        json!({ "kind": "tool-calls" })
                    }
                    FinishReason::MaxTokens => {
                        self.finish_kind = "max-tokens".into();
                        json!({ "kind": "max-tokens" })
                    }
                    FinishReason::ContentFilter => {
                        self.finish_kind = "error".into();
                        json!({
                            "kind": "error",
                            "failure": {
                                "code": "CONTENT_REFUSED",
                                "message": "The provider refused the response under its content policy.",
                            }
                        })
                    }
                    FinishReason::Cancelled => {
                        self.finish_kind = "aborted".into();
                        json!({
                            "kind": "aborted",
                            "failure": {
                                "code": "CANCELLED",
                                "message": "The canonical model attempt was cancelled.",
                            }
                        })
                    }
                };
                self.open.clear();
                let c = json!({ "type": "finish", "reason": reason_wire });
                self.push_chunk(time, c.clone());
                emitted.push((time, c));
            }
            LanguageEvent::Failed { error, .. } => {
                let is_cancelled = format!("{:?}", error.kind()).eq_ignore_ascii_case("cancelled");
                self.finish_kind = if is_cancelled {
                    "aborted".into()
                } else {
                    "error".into()
                };
                let c = json!({
                    "type": "finish",
                    "reason": {
                        "kind": self.finish_kind,
                        "failure": {
                            "code": format!("provider.{:?}", error.kind()).to_lowercase(),
                            "message": error.safe_summary(),
                        }
                    }
                });
                self.open.clear();
                self.push_chunk(time, c.clone());
                emitted.push((time, c));
            }
            LanguageEvent::Source { .. } | LanguageEvent::Warning { .. } => {}
        }
        emitted
    }

    fn into_assembled(mut self) -> AssembledAttempt {
        for (_, block) in self.open {
            if block.kind != "tool-call" && !block.text.is_empty() {
                self.closed_blocks.push(json!({
                    "type": block.kind,
                    "text": block.text,
                }));
            }
        }
        AssembledAttempt {
            stream_snapshot: self.stream_snapshot,
            blocks: self.closed_blocks,
            tool_calls: self.tool_calls,
            usage_raw: self.usage_raw,
            usage_wire: self.usage_wire,
            finish_kind: self.finish_kind,
            ttft_ms: self.ttft_ms,
        }
    }
}

fn token_usage_to_wire(usage: &TokenUsage) -> Value {
    let cached = usage
        .cache_read_tokens()
        .unwrap_or(0)
        .saturating_add(usage.cache_write_tokens().unwrap_or(0));
    let mut obj = json!({
        "inputTokens": usage.input_tokens().saturating_sub(cached),
        "outputTokens": usage.output_tokens(),
        "totalTokens": usage.input_tokens().saturating_add(usage.output_tokens()),
    });
    if let Some(cr) = usage.cache_read_tokens() {
        obj["cacheReadTokens"] = json!(cr);
    }
    if let Some(cw) = usage.cache_write_tokens() {
        obj["cacheWriteTokens"] = json!(cw);
    }
    if let Some(rt) = usage.reasoning_tokens() {
        obj["reasoningTokens"] = json!(rt);
    }
    obj
}

fn model_selection_to_wire(selection: &ModelSelection) -> Value {
    let route = &selection.model;
    let mut wire = json!({
        "provider": route.deployment(),
        "model": route.model(),
    });
    if let Some(effort) = &selection.reasoning_effort {
        wire["reasoningEffort"] = json!(effort.as_str());
    }
    wire
}

fn goal_state_to_wire(goal_state: rsi_agent_goal::GoalState, revision: u64, time: u64) -> Value {
    match goal_state.goal {
        Some(g) => {
            let mut goal_obj = json!({
                "id": g.id.as_str(),
                "revision": revision,
                "objective": g.objective,
                "phase": g.phase,
                "maxGoalRounds": g.max_rounds,
            });
            if let Some(reason) = g.reason {
                goal_obj["blockedReason"] = json!(reason);
            }
            json!({
                "goal": goal_obj,
                "roundsStarted": g.allocated_rounds,
                "updatedAt": time,
            })
        }
        None => Value::Null,
    }
}

fn extract_agent_message_source(
    session_id: &SessionId,
    message: &AgentMessage,
) -> (String, Value, String, Option<String>) {
    match &message.source {
        AgentMessageSource::Human { attribution } => {
            if let Some(attr) = attribution {
                let kind = attr
                    .source
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .to_owned();
                let rpc_id = attr
                    .source
                    .get("rpcId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| Some(message.message_id.as_str().to_owned()));
                return (attr.id.clone(), attr.source.clone(), kind, rpc_id);
            }
            let mid = message.message_id.as_str();
            (
                format!("rsi:{session_id}:input:{mid}"),
                json!({ "kind": "user", "rpcId": mid }),
                "user".into(),
                Some(mid.to_owned()),
            )
        }
        AgentMessageSource::Application { attribution } => {
            if let Some(attr) = attribution {
                let kind = attr
                    .source
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("rsi-application")
                    .to_owned();
                let rpc_id = attr
                    .source
                    .get("rpcId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                return (attr.id.clone(), attr.source.clone(), kind, rpc_id);
            }
            let mid = message.message_id.as_str();
            (
                format!("rsi:{session_id}:input:{mid}"),
                json!({ "kind": "rsi-application" }),
                "rsi-application".into(),
                None,
            )
        }
        _ => {
            let mid = message.message_id.as_str();
            (
                format!("rsi:{session_id}:input:{mid}"),
                json!({ "kind": "rsi-context" }),
                "system".into(),
                None,
            )
        }
    }
}

fn input_source_message_id(source: &InputMessageSource) -> Option<&str> {
    match source {
        InputMessageSource::Human { message_id, .. }
        | InputMessageSource::Application { message_id, .. }
        | InputMessageSource::Command { message_id, .. }
        | InputMessageSource::Program { message_id, .. }
        | InputMessageSource::Continuation { message_id, .. }
        | InputMessageSource::Agent { message_id, .. }
        | InputMessageSource::Completion { message_id, .. } => Some(message_id.as_str()),
        _ => None,
    }
}

/// Converts native `AgentMessageContent` blocks into exact DSH `0.2.3-alpha.3` content blocks (`R13`).
pub(crate) fn convert_agent_content(content: &[AgentMessageContent]) -> Vec<Value> {
    content
        .iter()
        .map(|part| match part {
            AgentMessageContent::Text { text } => json!({ "type": "text", "text": text }),
            AgentMessageContent::File { file } => json!({
                "type": "file",
                "attachment": {
                    "attachmentId": format!("sha256:{}", file.id().as_str()),
                    "name": file.name(),
                    "bytes": file.bytes(),
                }
            }),
            AgentMessageContent::Image {
                media,
                presentation,
            } => {
                let mut att = json!({
                    "attachmentId": format!("sha256:{}", media.id.as_str()),
                    "mediaType": media.mime,
                    "bytes": media.bytes,
                    "width": media.width,
                    "height": media.height,
                });
                if let Some(pres) = presentation {
                    if let Some(n) = pres.name() {
                        att["name"] = json!(n);
                    }
                    if let Some(orig) = &pres.original_dimensions {
                        att["originalDimensions"] = json!({
                            "width": orig.width.get(),
                            "height": orig.height.get(),
                        });
                    }
                }
                json!({
                    "type": "image",
                    "attachment": att,
                })
            }
            AgentMessageContent::Reference { reference } => {
                json!({ "type": "text", "text": reference.preview })
            }
        })
        .collect()
}

fn build_claimed_input_message(
    session_id: &SessionId,
    fact_seq: u64,
    source: &InputMessageSource,
    content: &[AgentMessageContent],
) -> Value {
    if let InputMessageSource::PluginContext {
        tool: Some(origin), ..
    } = source
    {
        return json!({
            "id": origin.message_id,
            "role": "user",
            "source": origin.source,
            "content": convert_agent_content(content),
        });
    }
    let is_dev = matches!(source.input_role(), PreparedInputRole::Developer);
    let role = if is_dev { "developer" } else { "user" };
    let blocks = if is_dev {
        let joined: Vec<&str> = content
            .iter()
            .filter_map(|b| match b {
                AgentMessageContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        vec![json!({ "type": "text", "text": joined.join("\n") })]
    } else {
        convert_agent_content(content)
    };
    let (msg_id, msg_source) = match source {
        InputMessageSource::Human {
            message_id,
            attribution,
        } => {
            if let Some(attr) = attribution {
                (attr.id.clone(), attr.source.clone())
            } else {
                (
                    format!("rsi:{session_id}:input:{message_id}"),
                    json!({ "kind": "user", "rpcId": message_id.as_str() }),
                )
            }
        }
        InputMessageSource::Application {
            message_id,
            attribution,
        } => {
            if let Some(attr) = attribution {
                (attr.id.clone(), attr.source.clone())
            } else {
                (
                    format!("rsi:{session_id}:input:{message_id}"),
                    json!({ "kind": "rsi-application" }),
                )
            }
        }
        _ => {
            let fallback_id = input_source_message_id(source)
                .map_or_else(|| fact_seq.to_string(), str::to_owned);
            (
                format!("rsi:{session_id}:input:{fallback_id}"),
                json!({ "kind": "rsi-context" }),
            )
        }
    };
    json!({
        "id": msg_id,
        "role": role,
        "source": msg_source,
        "content": blocks,
    })
}

fn resolve_step_inputs(
    session_id: &SessionId,
    decision_seq: u64,
    claims: &[ClaimedInputFact],
    decision: &StepInputDecision,
) -> Option<Vec<Value>> {
    let messages = decision.messages()?;
    let mut out = Vec::with_capacity(messages.len());
    for (idx, item) in messages.iter().enumerate() {
        match item {
            PreparedInput::Claimed { claim } => {
                let target_seq = claim.fact_seq(decision_seq);
                let ord = claim.ordinal() as usize;
                if let Some(claimed) = claims.iter().find(|c| c.fact_seq == target_seq)
                    && let Some(msg) = claimed.messages.get(ord)
                {
                    out.push(msg.clone());
                }
            }
            PreparedInput::Replacement { message, .. } | PreparedInput::Added { message } => {
                let role = match message.role() {
                    PreparedInputRole::Developer => "developer",
                    PreparedInputRole::User => "user",
                };
                let attr = message.attribution();
                let id = if attr.id.is_empty() {
                    format!("rsi:{session_id}:prepared:{idx}")
                } else {
                    attr.id.clone()
                };
                out.push(json!({
                    "id": id,
                    "role": role,
                    "source": attr.source,
                    "content": convert_agent_content(message.content()),
                }));
            }
        }
    }
    Some(out)
}

fn extract_text_preview(msg: &Value) -> String {
    msg.get("content")
        .and_then(Value::as_array)
        .map(|arr| extract_blocks_text(arr))
        .unwrap_or_default()
}

fn extract_blocks_text(blocks: &[Value]) -> String {
    let mut out = String::new();
    for b in blocks {
        if b.get("type").and_then(Value::as_str) == Some("text")
            && let Some(t) = b.get("text").and_then(Value::as_str)
            && !t.trim().is_empty()
        {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(t.trim());
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut end = text.len();
    for (i, (byte_idx, _)) in text.char_indices().enumerate() {
        if i == max_chars {
            end = byte_idx;
            break;
        }
    }
    text[..end].to_owned()
}

#[derive(Debug)]
pub(crate) struct SessionHistoryRuntime {
    ingress: Arc<dyn SessionIngress>,
    store: Arc<dyn SessionStore>,
    projections: Arc<dyn SessionProjections>,
    workspaces: Arc<dyn WorkspaceIngress>,
    navigation: Arc<Navigation>,
    defaults: Option<Arc<dyn AgentSettingsSource>>,
    dispatch: Arc<dyn ApiDispatch>,
    event_hub: Arc<EventHub>,
    workspace_files: Arc<WorkspaceFileRuntime>,
    sessions: RwLock<HashMap<String, Arc<Mutex<ProjectedSession>>>>,
    live_slots: RwLock<HashMap<String, Arc<SessionLiveSlot>>>,
    live_watchers: Mutex<HashMap<String, CancellationToken>>,
    lifetime: CancellationToken,
}

impl SessionHistoryRuntime {
    #[expect(clippy::too_many_arguments, reason = "Direct injection of host domain contracts")]
    pub fn new(
        ingress: Arc<dyn SessionIngress>,
        store: Arc<dyn SessionStore>,
        projections: Arc<dyn SessionProjections>,
        workspaces: Arc<dyn WorkspaceIngress>,
        navigation: Arc<Navigation>,
        defaults: Option<Arc<dyn AgentSettingsSource>>,
        dispatch: Arc<dyn ApiDispatch>,
        event_hub: Arc<EventHub>,
        workspace_files: Arc<WorkspaceFileRuntime>,
        lifetime: CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            ingress,
            store,
            projections,
            workspaces,
            navigation,
            defaults,
            dispatch,
            event_hub,
            workspace_files,
            sessions: RwLock::new(HashMap::new()),
            live_slots: RwLock::new(HashMap::new()),
            live_watchers: Mutex::new(HashMap::new()),
            lifetime,
        })
    }

    fn default_model_wire(&self) -> Value {
        if let Some(defaults) = &self.defaults
            && let Ok(settings) = defaults.current()
        {
            let m = settings.default_model();
            let mut next = json!({
                "provider": m.deployment(),
                "model": m.model(),
            });
            if let Some(eff) = settings.default_reasoning_effort() {
                next["reasoningEffort"] = json!(eff.as_str());
            }
            return next;
        }
        json!({ "provider": "deepseek", "model": "deepseek-chat" })
    }

    fn live_slot_for(&self, session_id: &str) -> Arc<SessionLiveSlot> {
        if let Some(existing) = self
            .live_slots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
        {
            return existing;
        }
        let mut map = self
            .live_slots
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(session_id.to_owned())
            .or_insert_with(|| Arc::new(SessionLiveSlot::default()))
            .clone()
    }

    pub(crate) fn lookup_queue_item(
        &self,
        session_id: &str,
        item_id: &str,
    ) -> Option<ResolvedQueueItem> {
        let proj_arc = self
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()?;
        let guard = proj_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard
            .inbox
            .get(item_id)
            .or_else(|| guard.inbox.values().find(|e| e.wire_id == item_id))?;
        let message_id = MessageId::new(&entry.id).ok()?;
        let active_turn_id = guard.turn_id.as_deref().and_then(|t| TurnId::new(t).ok());
        Some(ResolvedQueueItem {
            message_id,
            slot_id: entry.slot_id.clone(),
            target: entry.target,
            active_turn_id,
            rpc_id: entry.rpc_id.clone(),
        })
    }

    pub async fn list_sessions(&self, caller: &CallOrigin) -> Result<Value, RemoteError> {
        let service = self.ingress.scoped(caller.clone());
        let mut all_rows = Vec::new();
        let mut all_metas = Vec::new();
        let mut after = None;
        for _ in 0..MAX_RECENT_SESSION_PAGES {
            let page = service
                .list_recent(after.as_ref(), 64)
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?;
            let metas = self
                .navigation
                .workspace_catalog_metadata(&page.sessions)
                .await
                .unwrap_or_else(|_| vec![Default::default(); page.sessions.len()]);
            let next = page.next;
            all_rows.extend(page.sessions);
            all_metas.extend(metas);
            if next.is_none() {
                break;
            }
            after = next;
        }

        let ids: Vec<SessionId> = all_rows
            .iter()
            .map(|r| r.header.session_id().clone())
            .collect();
        let running = if ids.is_empty() {
            BTreeSet::new()
        } else {
            self.projections.running_sessions(&ids).unwrap_or_default()
        };
        let mut items = Vec::with_capacity(all_rows.len() + 4);
        let mut seen_ids = HashSet::with_capacity(all_rows.len() + 4);

        for (row, meta) in all_rows.iter().zip(all_metas.iter()) {
            let sid = row.header.session_id().as_str().to_owned();
            if row.header.fork_origin().is_some() {
                continue;
            }
            seen_ids.insert(sid.clone());
            let is_running = running.contains(row.header.session_id());
            let cached_arc = self
                .sessions
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&sid)
                .cloned();
            if let Some(proj_arc) = cached_arc {
                let mut guard = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(persisted_title) = &meta.title
                    && guard.title_current.as_str() != Some(persisted_title.as_str())
                {
                    guard.title_current = json!(persisted_title);
                    guard.title_is_custom = true;
                }
                let mut item = json!({
                    "sessionId": sid,
                    "updatedAt": guard.updated_at_ms.max(row.last_activity_ms),
                    "agentAvailable": true,
                    "formatStatus": "current",
                    "running": is_running,
                    "blank": row.header.is_before_first_turn(row.durable_fact_seq),
                    "cwd": guard.cwd,
                    "projections": {
                        "kind": "sequenced",
                        "asOfSeq": guard.cursor(),
                        "values": guard.summary_projection_values(),
                    }
                });
                if let Some(origin) = row.header.fork_origin() {
                    item["parentSessionId"] = json!(origin.parent.session_id().as_str());
                    item["origin"] = json!("subagent");
                } else if let Some(hist) = row.header.history_origin() {
                    item["parentSessionId"] = json!(hist.parent_session_id.as_str());
                }
                items.push(item);
            } else {
                // Cold session: zero Zstd frame decompressions; uses `Navigation` persisted title!
                let default_m = row.header.settings().default_model();
                let mut next_m = json!({
                    "provider": default_m.deployment(),
                    "model": default_m.model(),
                });
                if let Some(eff) = row.header.settings().default_reasoning_effort() {
                    next_m["reasoningEffort"] = json!(eff.as_str());
                }
                let mut item = json!({
                    "sessionId": sid,
                    "updatedAt": row.last_activity_ms.max(row.header.created_at_ms()),
                    "agentAvailable": false,
                    "formatStatus": "current",
                    "running": is_running,
                    "blank": row.header.is_before_first_turn(row.durable_fact_seq),
                    "cwd": row.working_coordinates().path(),
                    "projections": {
                        "kind": "cached",
                        "asOfSeq": if row.durable_fact_seq == 0 {
                            if row.header.is_before_first_turn(0) { -1 } else { 0 }
                        } else {
                            row.durable_fact_seq as i64
                        },
                        "values": {
                            "modelSelection": { "lastUsed": Value::Null, "next": next_m },
                            "agentPreset": row.header.agent_preset_id().as_str(),
                            "goal": Value::Null,
                            "plan": { "active": false, "pending": false },
                            "title": meta.title,
                            "tokenUsage": {
                                "uncachedInputTokens": 0,
                                "outputTokens": 0,
                                "cacheReadTokens": 0,
                                "cacheWriteTokens": 0,
                            },
                            "userQuestions": { "active": [], "settled": [] },
                        }
                    }
                });
                if let Some(origin) = row.header.fork_origin() {
                    item["parentSessionId"] = json!(origin.parent.session_id().as_str());
                    item["origin"] = json!("subagent");
                } else if let Some(hist) = row.header.history_origin() {
                    item["parentSessionId"] = json!(hist.parent_session_id.as_str());
                }
                items.push(item);
            }
        }

        if let CallOrigin::Device(device) = caller
            && let Ok(drafts) = self.ingress.device_drafts(device, None).await
        {
            let default_m = self.default_model_wire();
            for draft in drafts {
                let sid = draft.session_id.as_str().to_owned();
                if seen_ids.contains(&sid) {
                    continue;
                }
                seen_ids.insert(sid.clone());
                items.push(json!({
                    "sessionId": sid,
                    "updatedAt": draft.created_at_ms,
                    "agentAvailable": true,
                    "formatStatus": "current",
                    "running": false,
                    "blank": draft.inherited_turns == 0,
                    "cwd": draft.coordinates.path(),
                    "projections": {
                        "kind": "sequenced",
                        "asOfSeq": -1,
                        "values": {
                            "modelSelection": { "lastUsed": Value::Null, "next": default_m },
                            "agentPreset": "default",
                            "goal": Value::Null,
                            "plan": { "active": false, "pending": false },
                            "title": Value::Null,
                            "tokenUsage": {
                                "uncachedInputTokens": 0,
                                "outputTokens": 0,
                                "cacheReadTokens": 0,
                                "cacheWriteTokens": 0,
                            },
                            "userQuestions": { "active": [], "settled": [] },
                        }
                    }
                }));
            }
        }

        items.sort_by(|a, b| {
            let ua = a.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
            let ub = b.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
            ub.cmp(&ua)
        });
        Ok(json!({ "items": items }))
    }

    pub async fn search_sessions(
        self: &Arc<Self>,
        caller: &CallOrigin,
        query: &str,
    ) -> Result<Value, RemoteError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || trimmed.len() > 500 || trimmed.contains('\0') {
            return Err(RemoteError::bad_request("invalid session search query"));
        }
        let needle = trimmed.to_lowercase();
        let service = self.ingress.scoped(caller.clone());

        let mut hits = Vec::with_capacity(SESSION_SEARCH_LIMIT);
        let mut has_more = false;
        let mut after = None;

        'pages: for _ in 0..MAX_RECENT_SESSION_PAGES {
            let page = service
                .list_recent(after.as_ref(), 64)
                .await
                .map_err(|e| RemoteError::internal(e.to_string()))?;
            let metas = self
                .navigation
                .workspace_catalog_metadata(&page.sessions)
                .await
                .unwrap_or_else(|_| vec![Default::default(); page.sessions.len()]);

            for (row, meta) in page.sessions.iter().zip(metas.iter()) {
                if row.header.fork_origin().is_some() {
                    continue;
                }
                let sid_obj = row.header.session_id();
                let sid = sid_obj.as_str();

                // Fast check if already projected in memory:
                let warm = self
                    .sessions
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(sid)
                    .cloned();

                let found = if let Some(proj_arc) = warm {
                    let guard = proj_arc
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    search_warm_projection(&guard, meta.title.as_deref(), &needle)
                } else {
                    // Cold session: stream facts directly from `SessionStore` without polluting
                    // `self.sessions` (`R19`)!
                    self.search_cold_session_store(
                        sid_obj,
                        row.durable_fact_seq,
                        meta.title.as_deref(),
                        &needle,
                    )
                    .await
                };

                if let Some((snippet, match_count)) = found {
                    if hits.len() == SESSION_SEARCH_LIMIT {
                        has_more = true;
                        break 'pages;
                    }
                    hits.push(json!({
                        "sessionId": sid,
                        "snippet": snippet,
                        "matchCount": match_count,
                    }));
                }
            }

            if page.next.is_none() {
                break;
            }
            after = page.next;
        }

        Ok(json!({
            "items": hits,
            "hasMore": has_more,
        }))
    }

    async fn search_cold_session_store(
        &self,
        sid: &SessionId,
        durable_fact_seq: u64,
        custom_title: Option<&str>,
        needle_lower: &str,
    ) -> Option<(String, usize)> {
        let mut match_count = 0usize;
        let mut latest_snippet: Option<String> = None;

        if let Some(title) = custom_title
            && title.to_lowercase().contains(needle_lower)
        {
            match_count += 1;
            latest_snippet = Some(truncate_chars(title, 240));
        }

        let mut cur_fact = 0u64;
        while cur_fact < durable_fact_seq {
            let limit = (durable_fact_seq - cur_fact).min(128) as usize;
            let page = match self
                .store
                .read_facts(sid, cur_fact, limit, 4 * 1024 * 1024)
                .await
            {
                Ok(p) => p,
                Err(StoreError::ReadRequiresCapacity { minimum_bytes }) => {
                    let Ok(p) = self.store.read_facts(sid, cur_fact, 1, minimum_bytes).await else {
                        break;
                    };
                    p
                }
                Err(_) => break,
            };
            if page.facts.is_empty() {
                break;
            }
            for fact in &page.facts {
                cur_fact = fact.seq();
                match fact.body() {
                    SessionFactBody::TurnAccepted { text, .. } => {
                        if text.to_lowercase().contains(needle_lower) {
                            match_count += 1;
                            latest_snippet = Some(truncate_chars(text.trim(), 240));
                        }
                    }
                    SessionFactBody::InputMessageClaimed { content, .. } => {
                        for part in content {
                            if let AgentMessageContent::Text { text } = part
                                && text.to_lowercase().contains(needle_lower)
                            {
                                match_count += 1;
                                latest_snippet = Some(truncate_chars(text.trim(), 240));
                            }
                        }
                    }
                    SessionFactBody::ModelAttemptSettled {
                        attempt,
                        purpose: ModelEventPurpose::Conversation,
                        ..
                    } => {
                        let assembled = assemble_attempt_log(attempt, fact.timestamp_ms());
                        let text = extract_blocks_text(&assembled.blocks);
                        if !text.is_empty() && text.to_lowercase().contains(needle_lower) {
                            match_count += 1;
                            latest_snippet = Some(truncate_chars(&text, 240));
                        }
                    }
                    _ => {}
                }
            }
        }

        latest_snippet.map(|snippet| (snippet, match_count.max(1)))
    }

    pub async fn rename_session(
        self: &Arc<Self>,
        caller: &CallOrigin,
        session_id: &str,
        raw_title: &str,
    ) -> Result<Value, RemoteError> {
        let title = raw_title.trim();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(RemoteError::new(
                "session/title-invalid",
                "Session title must be 1..=200 characters",
                json!({ "sessionId": session_id }),
            ));
        }
        let sid = SessionId::new(session_id).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )
        })?;
        // Persist durably via `Navigation` (`base.sqlite3`) (`R21`); if the target is still an
        // unpublished draft (for example a non-owner fork before its first turn), verify caller
        // draft ownership before accepting the draft-scoped title.
        let set_fut = self
            .navigation
            .set_title(caller.clone(), sid.clone(), Some(title.to_owned()))
            .map_err(|e| RemoteError::bad_request(e.to_string()))?;
        if let Err(err) = set_fut.await {
            let is_owned_draft = matches!(err, rsi_api_protocol::ApiError::Invalid(_))
                && match self.ingress.scoped(caller.clone()).attach(&sid).await {
                    Ok(h) => h.draft_snapshot().await.is_ok(),
                    Err(_) => false,
                };
            if !is_owned_draft {
                return Err(RemoteError::internal(err.to_string()));
            }
        }

        let proj_arc = self.ensure_projected(caller, session_id, false).await?;
        let (as_of_seq, changes_frame) = {
            let mut guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.init_published_proj_if_empty();
            guard.title_current = json!(title);
            guard.title_is_custom = true;
            let ev_idx = guard.push_custom_event(
                "session/title",
                now_ms(),
                json!({
                    "title": title,
                    "messageSeqs": [],
                    "source": { "kind": "user" },
                }),
            );
            let ev = guard.events[ev_idx].clone();
            self.broadcast_custom_event(session_id, ev);
            let cur = guard.cursor();
            guard
                .published_proj
                .insert("title".into(), (cur, json!(title)));
            let frame = json!({
                "type": "projection",
                "sessionId": session_id,
                "seq": cur,
                "changes": [{ "key": "title", "val": title }],
            });
            (cur, frame)
        };
        let _ = self
            .event_hub
            .projection_tx
            .send((session_id.to_owned(), changes_frame));
        self.event_hub.notify_workspace_changed();
        Ok(json!({ "title": title, "seq": as_of_seq }))
    }

    pub async fn ensure_projected(
        self: &Arc<Self>,
        caller: &CallOrigin,
        session_id: &str,
        start_live_watch: bool,
    ) -> Result<Arc<Mutex<ProjectedSession>>, RemoteError> {
        let sid = SessionId::new(session_id).map_err(|_| {
            RemoteError::new(
                "session/not-found",
                format!("session \"{session_id}\" not found"),
                json!({ "sessionId": session_id }),
            )
        })?;
        let service = self.ingress.scoped(caller.clone());
        let (summary_opt, header, durable_fact_seq, durable_control_seq, handle_opt) =
            match service.read_summary(&sid).await {
                Ok(summary) => {
                    let hdr = summary.header.clone();
                    let df = summary.durable_fact_seq;
                    let dc = summary.durable_control_seq;
                    (Some(summary), hdr, df, dc, None)
                }
                Err(SessionError::NotFound(_)) => {
                    let handle = service.attach(&sid).await.map_err(|_| {
                        RemoteError::new(
                            "session/not-found",
                            format!("session \"{session_id}\" not found"),
                            json!({ "sessionId": session_id }),
                        )
                    })?;
                    let hdr = handle
                        .header()
                        .await
                        .map_err(|e| RemoteError::internal(e.to_string()))?;
                    (None, hdr, 0, 0, Some(handle))
                }
                Err(e) => return Err(RemoteError::internal(e.to_string())),
            };

        let persisted_title = if let Some(summary) = summary_opt {
            self.navigation
                .workspace_catalog_metadata(&[summary])
                .await
                .ok()
                .and_then(|mut v| v.pop())
                .and_then(|m| m.title)
        } else {
            None
        };

        let mut newly_created = false;
        let proj_arc = {
            let mut map = self
                .sessions
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !map.contains_key(session_id) && map.len() >= MAX_CACHED_COLD_SESSIONS {
                self.evict_one_cold_session_locked(&mut map);
            }
            let arc = map
                .entry(session_id.to_owned())
                .or_insert_with(|| {
                    newly_created = true;
                    let mut p = ProjectedSession::new(header.clone());
                    if let Some(custom) = &persisted_title {
                        p.title_current = json!(custom);
                        p.title_is_custom = true;
                    }
                    Arc::new(Mutex::new(p))
                })
                .clone();
            if let Ok(mut g) = arc.lock() {
                g.last_accessed = Instant::now();
                if let Some(custom) = &persisted_title
                    && g.title_current.as_str() != Some(custom.as_str())
                {
                    g.title_current = json!(custom);
                    g.title_is_custom = true;
                    g.dirty_projections |= DIRTY_TITLE;
                }
            }
            arc
        };

        if newly_created && let Some(ref handle) = handle_opt {
            if let Ok(mut proj_stream) = handle.observe_projections().await
                && let Some(Ok(snap)) = proj_stream.next().await
            {
                let mut g = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.apply_projection_snapshot(snap.snapshot(), header.created_at_ms(), false);
                g.dirty_projections = DIRTY_ALL;
            }
        }

        if newly_created && header.history_origin().is_some() {
            if let Err(err) = self.replay_inherited_intervals(&header, &proj_arc).await {
                let mut map = self
                    .sessions
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.remove(session_id);
                return Err(err);
            }
        }

        let already_watching = self
            .live_watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id);
        if !already_watching {
            self.catch_up_store(&sid, &proj_arc, 0, durable_fact_seq, durable_control_seq)
                .await?;
        }

        if start_live_watch {
            let handle = match handle_opt {
                Some(h) => Some(h),
                None => service.attach(&sid).await.ok(),
            };
            if let Some(handle) = handle {
                self.ensure_live_watcher(sid, handle, proj_arc.clone());
            }
        }

        Ok(proj_arc)
    }

    fn evict_one_cold_session_locked(
        &self,
        map: &mut HashMap<String, Arc<Mutex<ProjectedSession>>>,
    ) {
        let watchers = self
            .live_watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slots = self
            .live_slots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let victim = map
            .iter()
            .filter(|(sid, proj)| {
                if watchers.contains_key(*sid) {
                    return false;
                }
                if slots
                    .get(*sid)
                    .is_some_and(|s| s.followers.load(AtomicOrdering::Acquire) > 0)
                {
                    return false;
                }
                proj.try_lock().is_ok_and(|g| g.turn_id.is_none())
            })
            .min_by_key(|(_, proj)| {
                proj.try_lock()
                    .map_or_else(|_| Instant::now(), |g| g.last_accessed)
            })
            .map(|(sid, _)| sid.clone());
        if let Some(sid) = victim {
            map.remove(&sid);
        }
    }

    /// Replays all inherited ancestor intervals (`SessionHeader::history_origin`) in chronological
    /// ancestor order before catching up the forked child's own local store (`R17`).
    async fn replay_inherited_intervals(
        &self,
        header: &SessionHeader,
        proj_arc: &Arc<Mutex<ProjectedSession>>,
    ) -> Result<(), RemoteError> {
        let intervals =
            rsi_agent_store_protocol::capture_inherited_intervals(self.store.as_ref(), header)
                .await
                .map_err(|e| RemoteError::internal(format!("inherited history unavailable: {e}")))?;
        for interval in intervals {
            let Some(origin) = interval.source.history_origin() else {
                continue;
            };
            if origin.effective_turns == 0
                || origin.resolved_terminal_seq <= origin.resolved_after_seq
            {
                continue;
            }
            {
                let mut g = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.fact_cursor = origin.resolved_after_seq;
                g.control_cursor = 0;
            }
            self.catch_up_store(
                &origin.parent_session_id,
                proj_arc,
                origin.resolved_after_seq,
                origin.resolved_terminal_seq,
                origin.resolved_terminal_control_seq,
            )
            .await?;
        }
        let mut g = proj_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.fact_cursor = 0;
        g.control_cursor = 0;
        g.inbox.clear();
        Ok(())
    }

    /// Streams controls and facts from `SessionStore` and merges them in exact `fact_cursor`
    /// order: `Control(seq, fact_cursor = K)` runs immediately after all `Fact(f_seq <= K)` and
    /// strictly before `Fact(K + 1)` (`R18`).
    async fn catch_up_store(
        &self,
        sid: &SessionId,
        proj_arc: &Arc<Mutex<ProjectedSession>>,
        min_fact_seq: u64,
        mut target_fact_seq: u64,
        target_control_seq: u64,
    ) -> Result<(), RemoteError> {
        let (mut cur_fact, mut cur_ctrl) = {
            let guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (guard.fact_cursor, guard.control_cursor)
        };

        let mut fact_buf: std::collections::VecDeque<SessionFact> =
            std::collections::VecDeque::new();
        let mut ctrl_buf: std::collections::VecDeque<(AgentControlRecord, u64)> =
            std::collections::VecDeque::new();
        let mut facts_exhausted = cur_fact >= target_fact_seq;
        let mut ctrls_exhausted = cur_ctrl >= target_control_seq;

        loop {
            if ctrl_buf.is_empty() && !ctrls_exhausted {
                let limit = (target_control_seq.saturating_sub(cur_ctrl)).clamp(1, 64) as usize;
                let page = match self
                    .store
                    .read_controls(sid, cur_ctrl, limit, 4 * 1024 * 1024)
                    .await
                {
                    Err(StoreError::ReadRequiresCapacity { minimum_bytes }) => {
                        self.store
                            .read_controls(sid, cur_ctrl, 1, minimum_bytes)
                            .await
                    }
                    Err(StoreError::NotFound(_)) => break,
                    res => res,
                }
                .map_err(|e| RemoteError::internal(e.to_string()))?;
                if page.records.is_empty() {
                    ctrls_exhausted = true;
                } else {
                    for (rec, fc) in page.records.into_iter().zip(page.fact_cursors.into_iter()) {
                        cur_ctrl = rec.seq();
                        if cur_ctrl > target_control_seq {
                            ctrls_exhausted = true;
                            break;
                        }
                        if min_fact_seq > 0 && fc <= min_fact_seq {
                            continue;
                        }
                        if fc > target_fact_seq {
                            target_fact_seq = fc;
                            facts_exhausted = false;
                        }
                        ctrl_buf.push_back((rec, fc));
                    }
                    if cur_ctrl >= target_control_seq {
                        ctrls_exhausted = true;
                    }
                }
            }

            if fact_buf.is_empty() && !facts_exhausted {
                let limit = (target_fact_seq.saturating_sub(cur_fact)).clamp(1, 256) as usize;
                let page = match self
                    .store
                    .read_facts(sid, cur_fact, limit, 8 * 1024 * 1024)
                    .await
                {
                    Err(StoreError::ReadRequiresCapacity { minimum_bytes }) => {
                        self.store.read_facts(sid, cur_fact, 1, minimum_bytes).await
                    }
                    Err(StoreError::NotFound(_)) => break,
                    res => res,
                }
                .map_err(|e| RemoteError::internal(e.to_string()))?;
                if page.facts.is_empty() {
                    facts_exhausted = true;
                } else {
                    for fact in page.facts {
                        if fact.seq() > target_fact_seq {
                            facts_exhausted = true;
                            break;
                        }
                        cur_fact = fact.seq();
                        fact_buf.push_back(fact);
                    }
                    if cur_fact >= target_fact_seq {
                        facts_exhausted = true;
                    }
                }
            }

            if fact_buf.is_empty() && ctrl_buf.is_empty() {
                break;
            }

            let mut guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loop {
                // Apply every buffered control whose `fact_cursor <= guard.fact_cursor` BEFORE
                // advancing past `Fact(guard.fact_cursor + 1)`!
                while let Some((_, fc)) = ctrl_buf.front() {
                    if *fc <= guard.fact_cursor || (fact_buf.is_empty() && facts_exhausted) {
                        let (rec, _) = ctrl_buf.pop_front().expect("checked front");
                        guard.apply_control(&rec);
                    } else {
                        break;
                    }
                }

                // If we ran out of buffered controls while more controls exist in SQLite, refill
                // `ctrl_buf` BEFORE applying the next fact so we never skip a control at this cursor!
                if ctrl_buf.is_empty() && !ctrls_exhausted {
                    break;
                }

                if let Some(fact) = fact_buf.pop_front() {
                    guard.apply_fact(&fact);
                } else {
                    break;
                }
            }
        }
        Ok(())
    }

    fn ensure_live_watcher(
        self: &Arc<Self>,
        sid: SessionId,
        handle: Arc<dyn SessionHandle>,
        proj_arc: Arc<Mutex<ProjectedSession>>,
    ) {
        let sid_str = sid.as_str().to_owned();
        let stop = {
            let mut watchers = self
                .live_watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if watchers.contains_key(&sid_str) {
                return;
            }
            let child = self.lifetime.child_token();
            watchers.insert(sid_str.clone(), child.clone());
            child
        };

        let rt = self.clone();
        let live_slot = self.live_slot_for(&sid_str);
        tokio::spawn(async move {
            let obs_cursor = {
                let g = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                ObservationCursor {
                    fact_seq: g.fact_cursor,
                    control_seq: g.control_cursor,
                }
            };

            let obs_handle = handle.clone();
            let obs_rt = rt.clone();
            let obs_proj = proj_arc.clone();
            let obs_sid = sid_str.clone();
            let obs_stop = stop.clone();
            let obs_task = tokio::spawn(async move {
                let Ok(mut obs_stream) = obs_handle.observe(obs_cursor).await else {
                    return;
                };
                loop {
                    let next = tokio::select! {
                        biased;
                        () = obs_stop.cancelled() => break,
                        item = obs_stream.next() => item,
                    };
                    let Some(Ok(first)) = next else {
                        break;
                    };
                    let mut flush_now = is_observation_flush_boundary(&first, &obs_proj, true);
                    let mut batch = Vec::with_capacity(8);
                    batch.push(first);
                    while !flush_now && batch.len() < 64 {
                        let follow = tokio::select! {
                            biased;
                            () = obs_stop.cancelled() => break,
                            res = tokio::time::timeout(Duration::from_millis(5), obs_stream.next()) => res,
                        };
                        match follow {
                            Ok(Some(Ok(obs))) => {
                                flush_now = is_observation_flush_boundary(&obs, &obs_proj, false);
                                batch.push(obs);
                            }
                            _ => break,
                        }
                    }
                    obs_rt.apply_live_observation_batch(&obs_sid, &obs_proj, batch);
                }
            });

            let model_handle = handle.clone();
            let model_slot = live_slot.clone();
            let model_stop = stop.clone();
            let model_task = tokio::spawn(async move {
                let Ok(mut model_stream) = model_handle.observe_models().await else {
                    return;
                };
                let mut current_effect: Option<EffectId> = None;
                let mut cursor = ModelEventCursor::default();
                let mut converter = StreamChunkConverter::new(now_ms());
                let mut pending_chunks: Vec<(u64, Value)> = Vec::new();
                let mut saw_delta = false;

                loop {
                    let next = tokio::select! {
                        biased;
                        () = model_stop.cancelled() => break,
                        item = model_stream.next() => item,
                    };
                    let Some(Ok(mut observed)) = next else {
                        break;
                    };
                    tokio::task::yield_now().await;
                    while let Some(Some(Ok(newer))) =
                        futures_util::FutureExt::now_or_never(model_stream.next())
                    {
                        observed = newer;
                    }
                    let snap = observed.as_ref();
                    if snap.purpose != ModelEventPurpose::Conversation {
                        continue;
                    }
                    if current_effect.as_ref() != Some(&snap.effect_id) {
                        pending_chunks.clear();
                        saw_delta = false;
                        if !matches!(snap.status, ModelLiveStatus::Streaming) {
                            current_effect = None;
                            continue;
                        }
                        // Deterministic readiness check with `Notify` (`Note 2b`): no 16-yield loop!
                        let check_state = |slot: &SessionLiveSlot, eff: &str| {
                            let st = slot
                                .assistant
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let r = st
                                .active
                                .as_ref()
                                .is_some_and(|a| a.attempt_id == eff)
                                || st
                                    .pending_start
                                    .as_ref()
                                    .is_some_and(|p| p.attempt_id == eff);
                            let s = st.last_settled_attempt.as_deref() == Some(eff);
                            (r, s)
                        };
                        let notified = model_slot.assistant_notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        let (mut ready, settled) = check_state(&model_slot, snap.effect_id.as_str());
                        if !ready && !settled {
                            let _ = tokio::select! {
                                biased;
                                () = model_stop.cancelled() => break,
                                _ = tokio::time::timeout(Duration::from_millis(50), notified) => {}
                            };
                            (ready, _) = check_state(&model_slot, snap.effect_id.as_str());
                        }
                        if !ready {
                            continue;
                        }
                        current_effect = Some(snap.effect_id.clone());
                        cursor = ModelEventCursor::default();
                        converter = StreamChunkConverter::new(now_ms());
                    }

                    let mut saw_terminal_event = !matches!(snap.status, ModelLiveStatus::Streaming);
                    for ev_res in snap.prefix.events_after(&mut cursor) {
                        let Ok((elapsed, lang_ev)) = ev_res else {
                            continue;
                        };
                        if matches!(
                            lang_ev,
                            LanguageEvent::ContentDelta { .. }
                                | LanguageEvent::ContentStarted {
                                    content: ContentStart::ToolCall { .. },
                                    ..
                                }
                        ) {
                            saw_delta = true;
                        }
                        if matches!(
                            lang_ev,
                            LanguageEvent::Finished { .. } | LanguageEvent::Failed { .. }
                        ) {
                            saw_terminal_event = true;
                        }
                        pending_chunks.extend(converter.accept(elapsed, &lang_ev));
                    }
                    if !pending_chunks.is_empty() {
                        let mut st = model_slot
                            .assistant
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let is_active = st
                            .active
                            .as_ref()
                            .is_some_and(|a| a.attempt_id == snap.effect_id.as_str());
                        if !is_active {
                            if saw_terminal_event {
                                pending_chunks.clear();
                                saw_delta = false;
                                current_effect = None;
                                continue;
                            }
                            if saw_delta
                                && st
                                    .pending_start
                                    .as_ref()
                                    .is_some_and(|p| p.attempt_id == snap.effect_id.as_str())
                            {
                                let meta = st.pending_start.take().expect("checked pending_start");
                                st.revision += 1;
                                let rev = st.revision;
                                st.active = Some(LiveAssistantAttempt {
                                    attempt_id: meta.attempt_id.clone(),
                                    started_after_seq: meta.started_after_seq,
                                    turn: meta.turn,
                                    step: meta.step,
                                    next_index: 0,
                                    stream: Vec::new(),
                                });
                                let start_frame = json!({
                                    "type": "start",
                                    "revision": rev,
                                    "attemptId": meta.attempt_id,
                                    "startedAfterSeq": meta.started_after_seq,
                                    "turn": meta.turn,
                                    "step": meta.step,
                                });
                                let _ = model_slot.follow_tx.send(
                                    json!({ "type": "assistant-stream", "frame": start_frame }),
                                );
                            }
                        }
                        if st
                            .active
                            .as_ref()
                            .is_some_and(|a| a.attempt_id == snap.effect_id.as_str())
                        {
                            for (chunk_time, chunk_val) in pending_chunks.drain(..) {
                                st.revision += 1;
                                let rev = st.revision;
                                let active = st.active.as_mut().expect("checked active");
                                let idx = active.next_index;
                                active.next_index += 1;
                                active.stream.push(json!({
                                    "type": "chunk",
                                    "time": chunk_time,
                                    "chunk": chunk_val,
                                }));
                                let chunk_frame = json!({
                                    "type": "chunk",
                                    "revision": rev,
                                    "attemptId": snap.effect_id.as_str(),
                                    "index": idx,
                                    "time": chunk_time,
                                    "chunk": chunk_val,
                                });
                                let _ = model_slot.follow_tx.send(
                                    json!({ "type": "assistant-stream", "frame": chunk_frame }),
                                );
                            }
                        }
                    }

                    if saw_terminal_event {
                        pending_chunks.clear();
                        saw_delta = false;
                        current_effect = None;
                    }
                }
            });

            let inter_handle = handle.clone();
            let inter_hub = rt.event_hub.clone();
            let inter_sid = sid_str.clone();
            let inter_stop = stop.clone();
            let active_inter_count = Arc::new(AtomicUsize::new(0));
            let inter_count_clone = active_inter_count.clone();
            let inter_task = tokio::spawn(async move {
                let Ok(mut inter_stream) = inter_handle.observe_interactions().await else {
                    return;
                };
                let mut active_tokens: HashMap<String, CancellationToken> = HashMap::new();
                loop {
                    let next = tokio::select! {
                        biased;
                        () = inter_stop.cancelled() => break,
                        item = inter_stream.next() => item,
                    };
                    let Some(Ok(snapshot)) = next else {
                        break;
                    };
                    let mut current_keys = HashSet::new();
                    for approval in snapshot.approvals() {
                        let key = format!(
                            "approval:{}:{}",
                            approval.subject.session_id(),
                            approval.id
                        );
                        current_keys.insert(key.clone());
                        if !active_tokens.contains_key(&key) {
                            let wf_stop = inter_stop.child_token();
                            active_tokens.insert(key, wf_stop.clone());
                            spawn_approval_waterfall(
                                inter_hub.clone(),
                                inter_handle.clone(),
                                inter_sid.clone(),
                                approval.clone(),
                                wf_stop,
                            );
                        }
                    }
                    for question in snapshot.questions() {
                        let key = format!("question:{}:{}", question.session_id, question.id);
                        current_keys.insert(key.clone());
                        if !active_tokens.contains_key(&key) {
                            let wf_stop = inter_stop.child_token();
                            active_tokens.insert(key, wf_stop.clone());
                            spawn_question_waterfall(
                                inter_hub.clone(),
                                inter_handle.clone(),
                                inter_sid.clone(),
                                question.clone(),
                                wf_stop,
                            );
                        }
                    }
                    active_tokens.retain(|k, token| {
                        if current_keys.contains(k) {
                            true
                        } else {
                            token.cancel();
                            false
                        }
                    });
                    inter_count_clone.store(active_tokens.len(), AtomicOrdering::Release);
                }
            });

            // Reap idle session watcher when all UI followers leave and no turn/interaction is active (`R19`).
            let idle_stop = stop.clone();
            let idle_slot = live_slot.clone();
            let idle_proj = proj_arc.clone();
            let idle_task = tokio::spawn(async move {
                let mut idle_ticks = 0u8;
                let mut interval = tokio::time::interval(Duration::from_secs(15));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                interval.tick().await;
                loop {
                    tokio::select! {
                        biased;
                        () = idle_stop.cancelled() => break,
                        _ = interval.tick() => {}
                    }
                    let has_followers = idle_slot.followers.load(AtomicOrdering::Acquire) > 0;
                    let has_interactions = active_inter_count.load(AtomicOrdering::Acquire) > 0;
                    let in_turn = idle_proj
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .turn_id
                        .is_some();
                    if !has_followers && !has_interactions && !in_turn {
                        idle_ticks += 1;
                        if idle_ticks >= 2 {
                            idle_stop.cancel();
                            break;
                        }
                    } else {
                        idle_ticks = 0;
                    }
                }
            });

            let _ = tokio::join!(obs_task, model_task, inter_task, idle_task);
            drop(handle);
            rt.live_watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&sid_str);
        });
    }

    #[allow(clippy::too_many_lines)]
    fn apply_live_observation_batch(
        &self,
        session_id: &str,
        proj_arc: &Arc<Mutex<ProjectedSession>>,
        batch: Vec<SessionObservation>,
    ) {
        if batch.is_empty() {
            return;
        }
        let mut started_conv_effect: Option<(String, i64, u64, u64)> = None;
        let mut settled_conv_effects: Vec<String> = Vec::new();
        let mut saw_turn_start = false;
        let mut saw_turn_end = false;
        let mut saw_tool_result = false;
        let mut state_relevant = false;

        let (
            new_events,
            proj_frame,
            cwd_invalidation,
            current_cwd_path,
            was_in_turn,
            now_in_turn,
            user_msg_time,
        ) = {
            let mut guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.init_published_proj_if_empty();
            let before_len = guard.events.len();
            let before_cwd = guard.cwd.clone();
            let before_inbox_len = guard.inbox.len();
            let was_in_turn = guard.turn_id.is_some();

            for observation in batch {
                let prev_in_turn = guard.turn_id.is_some();
                match observation {
                    SessionObservation::Control {
                        record,
                        fact_cursor,
                        ..
                    } => {
                        if matches!(
                            record.body(),
                            AgentControlRecordBody::ActivationSettled { .. }
                                | AgentControlRecordBody::ActivationStarted { .. }
                                | AgentControlRecordBody::WaitParked { .. }
                                | AgentControlRecordBody::WaitResumed { .. }
                        ) {
                            state_relevant = true;
                        }
                        guard.enqueue_or_apply_control(fact_cursor, (*record).clone());
                    }
                    SessionObservation::Fact { fact, .. } => {
                        let mut conv_intent: Option<String> = None;
                        let mut conv_settled: Option<String> = None;
                        match fact.body() {
                            SessionFactBody::ModelIntent {
                                effect_id,
                                purpose: ModelPurpose::Conversation,
                                ..
                            } => {
                                conv_intent = Some(effect_id.as_str().to_owned());
                            }
                            SessionFactBody::ModelAttemptSettled {
                                effect_id,
                                purpose: ModelEventPurpose::Conversation,
                                ..
                            } => {
                                conv_settled = Some(effect_id.as_str().to_owned());
                            }
                            SessionFactBody::ToolResult { .. } => {
                                saw_tool_result = true;
                            }
                            _ => {}
                        }
                        guard.apply_fact(&fact);
                        if let Some(eff) = conv_intent {
                            started_conv_effect = Some((
                                eff,
                                guard.cursor(),
                                guard.turn.max(1),
                                guard.step.max(1),
                            ));
                        }
                        if let Some(eff) = conv_settled {
                            if started_conv_effect
                                .as_ref()
                                .is_some_and(|(s, ..)| s == &eff)
                            {
                                started_conv_effect = None;
                            }
                            settled_conv_effects.push(eff);
                        }
                    }
                }
                let cur_in_turn = guard.turn_id.is_some();
                if !prev_in_turn && cur_in_turn {
                    saw_turn_start = true;
                }
                if prev_in_turn && !cur_in_turn {
                    saw_turn_end = true;
                }
            }

            let new_events: Vec<Value> = guard.events[before_len..].to_vec();
            if !new_events.is_empty()
                || saw_turn_start
                || saw_turn_end
                || guard.inbox.len() != before_inbox_len
            {
                state_relevant = true;
            }
            let proj_frame = guard.drain_dirty_projection_frame(session_id);
            let cwd_invalidation = (guard.cwd != before_cwd)
                .then(|| (PathBuf::from(&before_cwd), PathBuf::from(&guard.cwd)));
            let current_cwd_path = PathBuf::from(&guard.cwd);
            let now_in_turn = guard.turn_id.is_some();
            let user_msg_time = new_events.iter().rev().find_map(|ev| {
                if ev.get("type").and_then(Value::as_str) == Some("user/message") {
                    ev.get("time").and_then(Value::as_u64)
                } else {
                    None
                }
            });
            (
                new_events,
                proj_frame,
                cwd_invalidation,
                current_cwd_path,
                was_in_turn,
                now_in_turn,
                user_msg_time,
            )
        };

        // Invalidate BOTH old and new cwd on working-directory change, and current cwd on ToolResult (`R30`).
        if let Some((old_cwd, new_cwd)) = cwd_invalidation {
            self.workspace_files.invalidate_cwd(&old_cwd);
            self.workspace_files.invalidate_cwd(&new_cwd);
        } else if saw_tool_result {
            self.workspace_files.invalidate_cwd(&current_cwd_path);
        }

        {
            let live_slot = self.live_slot_for(session_id);
            let mut notify_ready = false;
            let mut st = live_slot
                .assistant
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(last_eff) = settled_conv_effects.last() {
                st.pending_start = None;
                st.last_settled_attempt = Some(last_eff.clone());
                notify_ready = true;
            } else if saw_turn_end && started_conv_effect.is_none() {
                st.pending_start = None;
                notify_ready = true;
            }
            for ev in new_events {
                let ev_type = ev
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let ev_seq = ev.get("seq").and_then(Value::as_i64).unwrap_or(0);
                let _ = self
                    .event_hub
                    .session_event_tx
                    .send((session_id.to_owned(), ev.clone()));
                let _ = live_slot
                    .follow_tx
                    .send(json!({ "type": "event", "event": ev }));
                if (ev_type == "assistant/message" || ev_type == "assistant/attempt")
                    && let Some(active_id) = st.active.as_ref().map(|a| a.attempt_id.clone())
                    && settled_conv_effects.iter().any(|eff| eff == &active_id)
                {
                    let active = st.active.take().expect("checked active");
                    st.revision += 1;
                    let rev = st.revision;
                    let end_frame = json!({
                        "type": "end",
                        "revision": rev,
                        "attemptId": active.attempt_id,
                        "index": active.next_index,
                        "outcome": {
                            "kind": "committed",
                            "eventType": ev_type,
                            "seq": ev_seq,
                        }
                    });
                    let _ = live_slot
                        .follow_tx
                        .send(json!({ "type": "assistant-stream", "frame": end_frame }));
                }
            }
            if saw_turn_end
                && started_conv_effect.is_none()
                && let Some(active) = st.active.take()
            {
                st.revision += 1;
                let rev = st.revision;
                let abandoned_frame = json!({
                    "type": "end",
                    "revision": rev,
                    "attemptId": active.attempt_id,
                    "index": active.next_index,
                    "outcome": { "kind": "abandoned" },
                });
                let _ = live_slot
                    .follow_tx
                    .send(json!({ "type": "assistant-stream", "frame": abandoned_frame }));
            }
            if let Some((eff, started_after_seq, turn, step)) = started_conv_effect {
                st.pending_start = Some(PendingAssistantStart {
                    attempt_id: eff,
                    started_after_seq,
                    turn,
                    step,
                });
                notify_ready = true;
            }
            drop(st);
            if notify_ready {
                live_slot.assistant_notify.notify_waiters();
            }
        }
        if let Some(frame) = proj_frame {
            let _ = self
                .event_hub
                .projection_tx
                .send((session_id.to_owned(), frame));
        }
        if state_relevant {
            let _ = self.event_hub.session_state_tx.send(session_id.to_owned());
        }
        if !was_in_turn && now_in_turn {
            self.event_hub
                .emit_remote_event("api-session/status", vec![json!(session_id), json!(true)]);
        } else if was_in_turn && !now_in_turn {
            self.event_hub
                .emit_remote_event("api-session/status", vec![json!(session_id), json!(false)]);
        } else if !was_in_turn && !now_in_turn && saw_turn_start && saw_turn_end {
            self.event_hub
                .emit_remote_event("api-session/status", vec![json!(session_id), json!(true)]);
            self.event_hub
                .emit_remote_event("api-session/status", vec![json!(session_id), json!(false)]);
        } else if was_in_turn && now_in_turn && saw_turn_end && saw_turn_start {
            self.event_hub
                .emit_remote_event("api-session/status", vec![json!(session_id), json!(false)]);
            self.event_hub
                .emit_remote_event("api-session/status", vec![json!(session_id), json!(true)]);
        }
        if let Some(t) = user_msg_time {
            self.event_hub
                .emit_remote_event("api-session/activity", vec![json!(session_id), json!(t)]);
        }
    }

    pub async fn events_page(
        self: &Arc<Self>,
        caller: &CallOrigin,
        request: &Value,
    ) -> Result<Value, RemoteError> {
        let session_id = extract_address_session_id(request)?;
        let max_messages = request
            .get("maxMessages")
            .and_then(Value::as_u64)
            .unwrap_or(50) as usize;
        let before_seq = request.get("beforeSeq").and_then(Value::as_u64);
        let through_seq = request.get("throughSeq").and_then(Value::as_i64);
        let turn_window = request.get("turnWindow");

        let proj_arc = self.ensure_projected(caller, &session_id, false).await?;
        let guard = proj_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        paginate_projected(&guard, before_seq, max_messages, through_seq, turn_window)
    }

    pub async fn projections_snapshot(
        self: &Arc<Self>,
        caller: &CallOrigin,
        session_id: &str,
    ) -> Result<Value, RemoteError> {
        if session_id.is_empty() {
            return Err(RemoteError::bad_request("sessionId must not be empty"));
        }
        match self.ensure_projected(caller, session_id, false).await {
            Ok(proj_arc) => {
                let guard = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok(json!({
                    "kind": "sequenced",
                    "asOfSeq": guard.cursor(),
                    "values": guard.projection_values(),
                }))
            }
            Err(err) if err.code == "session/not-found" => Ok(Value::Null),
            Err(err) => Err(err),
        }
    }

    pub async fn read_state(
        self: &Arc<Self>,
        caller: &CallOrigin,
        session_id: &str,
    ) -> Result<Value, RemoteError> {
        let proj_arc = self.ensure_projected(caller, session_id, false).await?;
        let sid =
            SessionId::new(session_id).map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
        let running = self
            .projections
            .running_sessions(&[sid])
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        let pending_input = self.event_hub.pending_events_for_session(session_id);
        let guard = proj_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(json!({
            "cursor": guard.cursor(),
            "active": true,
            "running": running || guard.turn_id.is_some(),
            "queue": guard.queue_items_json(),
            "pendingInput": pending_input,
        }))
    }

    pub fn observe_state_stream(
        self: &Arc<Self>,
        caller: CallOrigin,
        session_id: String,
    ) -> BoxJsonStream {
        let rt = self.clone();
        let mut rx = self.event_hub.session_state_tx.subscribe();
        Box::pin(stream! {
            let mut last_state = rt.read_state(&caller, &session_id).await?;
            yield Ok(last_state.clone());
            loop {
                let should_read = match rx.recv().await {
                    Ok(changed_id) => changed_id == session_id,
                    Err(broadcast::error::RecvError::Lagged(_)) => true,
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if !should_read {
                    continue;
                }
                while matches!(
                    rx.try_recv(),
                    Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_))
                ) {}
                match rt.read_state(&caller, &session_id).await {
                    Ok(next_state) => {
                        if next_state != last_state {
                            last_state = next_state.clone();
                            yield Ok(next_state);
                        }
                    }
                    Err(err) => yield Err(err),
                }
            }
        })
    }

    pub async fn wait_session(
        self: &Arc<Self>,
        caller: &CallOrigin,
        request: &Value,
        stop: CancellationToken,
    ) -> Result<Value, RemoteError> {
        let session_id = request
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| RemoteError::bad_request("missing sessionId"))?;
        let timeout_ms = match request.get("timeoutMs") {
            None | Some(Value::Null) => 30_000,
            Some(v) => v
                .as_u64()
                .filter(|&ms| ms > 0 && ms <= 2_147_483_647)
                .ok_or_else(|| {
                    RemoteError::bad_request("timeoutMs must be a positive supported timer delay")
                })?,
        };
        let after_seq = match request.get("afterSeq") {
            None | Some(Value::Null) => -1,
            Some(v) => v
                .as_i64()
                .filter(|&seq| seq >= -1)
                .ok_or_else(|| {
                    RemoteError::bad_request(
                        "afterSeq must be an integer greater than or equal to -1",
                    )
                })?,
        };
        let max_messages = match request.get("maxMessages") {
            None | Some(Value::Null) => 50usize,
            Some(v) => v
                .as_u64()
                .filter(|&max| max > 0 && max <= 9_007_199_254_740_991)
                .and_then(|max| usize::try_from(max).ok())
                .ok_or_else(|| {
                    RemoteError::bad_request("maxMessages must be a positive safe integer")
                })?,
        };

        let proj_arc = self.ensure_projected(caller, session_id, true).await?;
        let mut rx = self.event_hub.session_state_tx.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut reason = "timeout";
        let mut final_state;

        loop {
            final_state = self.read_state(caller, session_id).await?;
            let has_pending = final_state
                .get("pendingInput")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let is_running = final_state
                .get("running")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if has_pending {
                reason = "input-required";
                break;
            }
            if !is_running {
                reason = "idle";
                break;
            }
            tokio::select! {
                biased;
                () = stop.cancelled() => return Err(RemoteError::cancelled("session/wait")),
                () = tokio::time::sleep_until(deadline) => {
                    final_state = self.read_state(caller, session_id).await?;
                    break;
                }
                res = rx.recv() => {
                    if matches!(res, Err(broadcast::error::RecvError::Closed)) {
                        break;
                    }
                }
            }
        }

        let through = final_state
            .get("cursor")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        let output = {
            let guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut records = Vec::new();
            let mut truncated = false;
            if through >= 0 {
                let upper = (through as usize).min(guard.events.len().saturating_sub(1));
                for idx in (0..=upper).rev() {
                    if (idx as i64) <= after_seq {
                        break;
                    }
                    let ev = &guard.events[idx];
                    if ev.get("type").and_then(Value::as_str) == Some("assistant/message")
                        && ev.get("surfaceOp").and_then(Value::as_str) == Some("append")
                    {
                        if records.len() == max_messages {
                            truncated = true;
                            break;
                        }
                        records.push(json!({ "type": "event", "event": ev }));
                    }
                }
            }
            json!({ "records": records, "truncated": truncated })
        };

        Ok(json!({
            "reason": reason,
            "state": final_state,
            "output": output,
        }))
    }

    pub fn follow_session_stream(
        self: &Arc<Self>,
        caller: CallOrigin,
        request: Value,
    ) -> BoxJsonStream {
        let rt = self.clone();
        Box::pin(stream! {
            let session_id = extract_address_session_id(&request)?;
            let max_messages = request
                .get("maxMessages")
                .and_then(Value::as_u64)
                .unwrap_or(50) as usize;
            let before_seq = request.get("beforeSeq").and_then(Value::as_u64);
            let through_seq = request.get("throughSeq").and_then(Value::as_i64);
            let turn_window = request.get("turnWindow");
            let want_assistant = request
                .get("assistantStream")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let live_slot = rt.live_slot_for(&session_id);
            live_slot.followers.fetch_add(1, AtomicOrdering::AcqRel);
            let _follower_guard = FollowerGuard {
                slot: live_slot.clone(),
            };

            let proj_arc = rt.ensure_projected(&caller, &session_id, true).await?;
            let (opening, opening_cursor, opening_rev, mut follow_rx) = build_follow_opening(
                &live_slot,
                &proj_arc,
                before_seq,
                max_messages,
                through_seq,
                turn_window,
                want_assistant,
            )?;

            yield Ok(opening);

            let mut next_seq = opening_cursor + 1;
            let mut last_rev = opening_rev;

            loop {
                match follow_rx.recv().await {
                    Ok(item) => {
                        match item.get("type").and_then(Value::as_str) {
                            Some("event") => {
                                if let Some(seq) = item
                                    .get("event")
                                    .and_then(|ev| ev.get("seq"))
                                    .and_then(Value::as_i64)
                                    && seq >= next_seq
                                {
                                    next_seq = seq + 1;
                                    yield Ok(item);
                                }
                            }
                            Some("assistant-stream") if want_assistant => {
                                if let Some(rev) = item
                                    .get("frame")
                                    .and_then(|f| f.get("revision"))
                                    .and_then(Value::as_u64)
                                    && rev > last_rev
                                {
                                    last_rev = rev;
                                    yield Ok(item);
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Never emit a second `snapshot` in the same generation! If assistant
                        // revisions were missed or the durable backlog exceeds `LAG_EVENT_REPLAY_CAP`,
                        // close the stream cleanly so `RemoteJournalStream` reconnects into a new
                        // generation with a fresh atomic `snapshot` + `assistantStream` (`R20`).
                        match try_recover_lagged_events(
                            &live_slot,
                            &proj_arc,
                            next_seq,
                            want_assistant,
                            last_rev,
                        ) {
                            Some(missed) => {
                                for ev in missed {
                                    if let Some(seq) = ev.get("seq").and_then(Value::as_i64) {
                                        next_seq = seq + 1;
                                    }
                                    yield Ok(json!({ "type": "event", "event": ev }));
                                }
                            }
                            None => break,
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    pub(crate) fn broadcast_custom_event(&self, session_id: &str, event: Value) {
        let _ = self
            .event_hub
            .session_event_tx
            .send((session_id.to_owned(), event.clone()));
        let slot = self.live_slot_for(session_id);
        let _ = slot
            .follow_tx
            .send(json!({ "type": "event", "event": event }));
    }

    pub(crate) async fn sync_handle_projections(
        &self,
        session_id: &str,
        handle: &dyn SessionHandle,
        proj_arc: &Arc<Mutex<ProjectedSession>>,
    ) {
        let hdr_preset = handle
            .header()
            .await
            .ok()
            .map(|h| h.agent_preset_id().as_str().to_owned());
        let snap_opt = match handle.observe_projections().await {
            Ok(mut stream) => stream.next().await.and_then(Result::ok),
            Err(_) => None,
        };
        let proj_frame = {
            let mut g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.init_published_proj_if_empty();
            let before_len = g.events.len();
            let now = now_ms();
            if let Some(preset) = hdr_preset.as_deref()
                && preset != g.agent_preset
            {
                g.agent_preset = preset.to_owned();
                g.dirty_projections |= DIRTY_PRESET;
                g.push_custom_event(
                    "agent-preset/selected",
                    now,
                    json!({ "agentPreset": preset }),
                );
            }
            if let Some(snap) = snap_opt {
                g.apply_projection_snapshot(snap.snapshot(), now, true);
            }
            let new_events: Vec<Value> = g.events[before_len..].to_vec();
            let frame = g.drain_dirty_projection_frame(session_id);
            for ev in new_events {
                self.broadcast_custom_event(session_id, ev);
            }
            frame
        };
        if let Some(frame) = proj_frame {
            let _ = self
                .event_hub
                .projection_tx
                .send((session_id.to_owned(), frame));
        }
    }

    pub(crate) async fn record_command_and_sync_projections(
        &self,
        session_id: &str,
        handle: &dyn SessionHandle,
        proj_arc: &Arc<Mutex<ProjectedSession>>,
        command_id: &str,
        name: &str,
        result_obj: &Value,
    ) {
        let snap_opt = match handle.observe_projections().await {
            Ok(mut stream) => stream.next().await.and_then(Result::ok),
            Err(_) => None,
        };
        let proj_frame = {
            let mut g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.init_published_proj_if_empty();
            let before_len = g.events.len();
            let now = now_ms();
            g.push_custom_event(
                "command/run",
                now,
                json!({
                    "commandId": command_id,
                    "name": name,
                    "source": { "kind": "user" },
                }),
            );
            if let Some(snap) = snap_opt {
                g.apply_projection_snapshot(snap.snapshot(), now, true);
            }
            let mut done_data = result_obj.clone();
            if let Some(map) = done_data.as_object_mut() {
                map.insert("commandId".into(), json!(command_id));
            }
            g.push_custom_event("command/done", now, done_data);
            let new_events: Vec<Value> = g.events[before_len..].to_vec();
            let frame = g.drain_dirty_projection_frame(session_id);
            for ev in new_events {
                self.broadcast_custom_event(session_id, ev);
            }
            frame
        };
        if let Some(frame) = proj_frame {
            let _ = self
                .event_hub
                .projection_tx
                .send((session_id.to_owned(), frame));
        }
    }

    pub fn control_baseline(&self) -> Value {
        let map = self
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut projections = Map::new();
        for (sid, arc) in map.iter() {
            let g = arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            projections.insert(
                sid.clone(),
                json!({
                    "asOfSeq": g.cursor(),
                    "values": g.projection_values(),
                }),
            );
        }
        json!({ "projections": projections })
    }

    pub async fn session_reference_candidates(
        self: &Arc<Self>,
        caller: &CallOrigin,
        current_session_id: Option<&str>,
        query: &str,
    ) -> Result<Value, RemoteError> {
        let needle = query.trim().to_lowercase();
        let current_cwd = if let Some(cur) = current_session_id {
            self.workspace_files
                .resolve_session_coordinates(caller, cur)
                .await
                .ok()
                .map(|c| c.path().to_owned())
        } else {
            None
        };
        let list = self.list_sessions(caller).await?;
        let mut out = Vec::new();
        if let Some(items) = list.get("items").and_then(Value::as_array) {
            for item in items {
                let Some(sid) = item.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                if current_session_id == Some(sid) {
                    continue;
                }
                let title = item
                    .get("projections")
                    .and_then(|p| p.get("values"))
                    .and_then(|v| v.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cwd = item
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                if needle.is_empty()
                    || sid.to_lowercase().contains(&needle)
                    || title.to_lowercase().contains(&needle)
                    || cwd.is_some_and(|c| c.to_lowercase().contains(&needle))
                {
                    let created_at = item
                        .get("createdAt")
                        .or_else(|| item.get("updatedAt"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    out.push(format_session_reference_candidate(
                        sid,
                        title,
                        cwd,
                        current_cwd.as_deref(),
                        created_at,
                    ));
                    if out.len() >= 20 {
                        break;
                    }
                }
            }
        }
        Ok(Value::Array(out))
    }

    pub async fn serve_changes_summary(
        self: &Arc<Self>,
        caller: &CallOrigin,
        query: Option<&str>,
    ) -> Response<ApplicationBody> {
        let Some((sid, seq)) = parse_session_seq_query(query) else {
            return plain_response(StatusCode::BAD_REQUEST, "Invalid change summary coordinates.");
        };
        let Ok(proj_arc) = self.ensure_projected(caller, &sid, false).await else {
            return plain_response(StatusCode::NOT_FOUND, "Change summary unavailable.");
        };
        let coord = {
            let g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.changes_turn_by_seq.get(&seq).cloned()
        };
        let Some((turn_num, turn_id, cwd)) = coord else {
            return plain_response(StatusCode::NOT_FOUND, "Change summary unavailable.");
        };
        match self
            .load_workspace_review_files(caller, &sid, &turn_id, &cwd)
            .await
        {
            Some((files, total, added, deleted)) => json_no_store_response(&json!({
                "turn": turn_num,
                "cwd": cwd,
                "files": files,
                "total": total,
                "added": added,
                "deleted": deleted,
            })),
            None => plain_response(StatusCode::NOT_FOUND, "Change summary unavailable."),
        }
    }

    pub async fn serve_changes_diff(
        self: &Arc<Self>,
        caller: &CallOrigin,
        query: Option<&str>,
    ) -> Response<ApplicationBody> {
        let Some((sid, seq, index)) = parse_session_seq_index_query(query) else {
            return plain_response(StatusCode::BAD_REQUEST, "Invalid changed file coordinates.");
        };
        let Ok(proj_arc) = self.ensure_projected(caller, &sid, false).await else {
            return plain_response(StatusCode::NOT_FOUND, "Change comparison unavailable.");
        };
        let coord = {
            let g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.changes_turn_by_seq.get(&seq).cloned()
        };
        let Some((_, turn_id, cwd)) = coord else {
            return plain_response(StatusCode::NOT_FOUND, "Change comparison unavailable.");
        };
        let Some((scope, interval_id, files)) =
            self.find_review_interval(caller, &sid, &turn_id, &cwd).await
        else {
            return plain_response(StatusCode::NOT_FOUND, "Change comparison unavailable.");
        };
        let Some(file) = files.get(index) else {
            return plain_response(StatusCode::NOT_FOUND, "Change comparison unavailable.");
        };
        let mut diff_text = String::new();
        let mut offset = 0;
        loop {
            let req = rsi_workspace_review_api::Request::Diff {
                scope: scope.clone(),
                id: interval_id.clone(),
                path: file.path.clone(),
                offset,
            };
            let Ok(reply) = call_review(&self.dispatch, caller, &req).await else {
                return plain_response(StatusCode::NOT_FOUND, "Change comparison unavailable.");
            };
            match reply {
                rsi_workspace_review_api::Reply::Diff {
                    text,
                    next_offset,
                    has_more,
                    ..
                } => {
                    diff_text.push_str(&text);
                    if has_more {
                        offset = next_offset;
                    } else {
                        break;
                    }
                }
                _ => {
                    return plain_response(
                        StatusCode::NOT_FOUND,
                        "Change comparison unavailable.",
                    );
                }
            }
        }
        json_no_store_response(&parse_unified_diff_to_dsh(&file.path, &diff_text))
    }

    pub fn serve_present_host() -> Response<ApplicationBody> {
        let hostname = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "localhost".into());
        let file_manager = if cfg!(windows) {
            json!({ "kind": "explorer", "label": "File Explorer" })
        } else if cfg!(target_os = "macos") {
            json!({ "kind": "finder", "label": "Finder" })
        } else {
            json!({ "kind": "files", "label": "Files" })
        };
        json_no_store_response(&json!({
            "name": hostname,
            "available": true,
            "fileManager": file_manager,
        }))
    }

    pub async fn serve_present_or_changes_open(
        self: &Arc<Self>,
        caller: &CallOrigin,
        is_owner: bool,
        method: &Method,
        path: &str,
        query: Option<&str>,
    ) -> Response<ApplicationBody> {
        if method == Method::POST && !is_owner {
            return plain_response(StatusCode::FORBIDDEN, "Host desktop open requires owner device.");
        }
        let Some((sid, seq, index)) = parse_session_seq_index_query(query) else {
            return plain_response(StatusCode::BAD_REQUEST, "Invalid file coordinates.");
        };
        if self
            .workspace_files
            .resolve_session_cwd(caller, &sid)
            .await
            .is_err()
        {
            return plain_response(
                StatusCode::FORBIDDEN,
                "Remote workspace paths cannot be opened on the local Host.",
            );
        }
        let Ok(proj_arc) = self.ensure_projected(caller, &sid, false).await else {
            return plain_response(StatusCode::NOT_FOUND, "Session not found.");
        };
        let resolved_path = if path == "/api/present.open" {
            let target_rel = {
                let g = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.events
                    .get(seq)
                    .filter(|ev| {
                        ev.get("type").and_then(Value::as_str) == Some("deliverables/presented")
                    })
                    .and_then(|ev| ev.get("data"))
                    .and_then(|d| d.get("files"))
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.get(index))
                    .and_then(|f| f.get("path"))
                    .and_then(Value::as_str)
                    .map(|rel| (PathBuf::from(&g.cwd), rel.to_owned()))
            };
            let Some((cwd, rel)) = target_rel else {
                return plain_response(StatusCode::NOT_FOUND, "Presented file not found.");
            };
            cwd.join(rel)
        } else {
            let coord = {
                let g = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.changes_turn_by_seq.get(&seq).cloned()
            };
            let Some((_, turn_id, cwd)) = coord else {
                return plain_response(StatusCode::NOT_FOUND, "Change summary unavailable.");
            };
            let Some((_, _, files)) =
                self.find_review_interval(caller, &sid, &turn_id, &cwd).await
            else {
                return plain_response(StatusCode::NOT_FOUND, "Change summary unavailable.");
            };
            let Some(file) = files.get(index) else {
                return plain_response(StatusCode::NOT_FOUND, "Changed file not found.");
            };
            PathBuf::from(&cwd).join(&file.path)
        };

        if method == Method::GET {
            return json_no_store_response(&json!([]));
        }
        let action = query_param(query, "action").unwrap_or_else(|| "open".into());
        let reveal = action == "reveal";
        let _ = super::workspace_files::open_host_path(&resolved_path, reveal).await;
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::CACHE_CONTROL, "no-store")
            .body(application_body_empty())
            .expect("valid 204 response")
    }

    pub async fn serve_session_markdown(
        self: &Arc<Self>,
        caller: &CallOrigin,
        method: &Method,
        query: Option<&str>,
    ) -> Response<ApplicationBody> {
        let Some(sid) = query_param(query, "sessionId").filter(|s| !s.is_empty()) else {
            return plain_response(
                StatusCode::BAD_REQUEST,
                "missing or invalid sessionId query parameter",
            );
        };
        let Ok(proj_arc) = self.ensure_projected(caller, &sid, false).await else {
            return plain_response(StatusCode::NOT_FOUND, "session not found");
        };
        let md = {
            let g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            render_session_markdown(&g)
        };
        let md_len = md.len();
        let body = if method == Method::HEAD {
            application_body_empty()
        } else {
            application_body_bytes(Bytes::from(md))
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/markdown; charset=utf-8")
            .header(header::CONTENT_LENGTH, md_len.to_string())
            .body(body)
            .expect("valid markdown response")
    }

    pub async fn serve_session_export_zip(
        self: &Arc<Self>,
        caller: &CallOrigin,
        method: &Method,
        query: Option<&str>,
    ) -> Response<ApplicationBody> {
        let Some(sid) = query_param(query, "sessionId").filter(|s| !s.is_empty()) else {
            return plain_response(
                StatusCode::BAD_REQUEST,
                "missing or invalid sessionId query parameter",
            );
        };
        let Ok(proj_arc) = self.ensure_projected(caller, &sid, false).await else {
            return plain_response(StatusCode::NOT_FOUND, "session not found");
        };
        // Stream JSONL directly to `Vec<u8>` and release the session lock BEFORE compression (`S8`).
        let jsonl = {
            let g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut hdr = g.dsh_header();
            if let Some(obj) = hdr.as_object_mut() {
                obj.insert("type".into(), json!("session"));
            }
            let mut buf = Vec::with_capacity(g.events.len().saturating_mul(160) + 256);
            let _ = serde_json::to_writer(&mut buf, &hdr);
            buf.push(b'\n');
            for ev in &g.events {
                if serde_json::to_writer(&mut buf, ev).is_ok() {
                    buf.push(b'\n');
                }
            }
            buf
        };
        let zip_bytes = if jsonl.len() > 64 * 1024 {
            tokio::task::spawn_blocking(move || build_single_file_zip("session.v4.jsonl", &jsonl))
                .await
                .unwrap_or_default()
        } else {
            build_single_file_zip("session.v4.jsonl", &jsonl)
        };
        let zip_len = zip_bytes.len();
        let safe_sid: String = sid
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        // Zero-clone move of `zip_bytes` into `Bytes` (`S8`)!
        let body = if method == Method::HEAD {
            application_body_empty()
        } else {
            application_body_bytes(Bytes::from(zip_bytes))
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"session-{safe_sid}.zip\""),
            )
            .header(header::CONTENT_LENGTH, zip_len.to_string())
            .body(body)
            .expect("valid zip response")
    }

    async fn load_workspace_review_files(
        &self,
        caller: &CallOrigin,
        session_id: &str,
        turn_id: &TurnId,
        cwd: &str,
    ) -> Option<(Vec<Value>, usize, u64, u64)> {
        let (_, _, files) = self
            .find_review_interval(caller, session_id, turn_id, cwd)
            .await?;
        let mut added = 0_u64;
        let mut deleted = 0_u64;
        let mut rows = Vec::with_capacity(files.len());
        for f in &files {
            added = added.saturating_add(f.added);
            deleted = deleted.saturating_add(f.removed);
            rows.push(json!({
                "path": f.path,
                "display": f.path,
                "added": f.added,
                "deleted": f.removed,
            }));
        }
        let total = rows.len();
        Some((rows, total, added, deleted))
    }

    async fn find_review_interval(
        &self,
        caller: &CallOrigin,
        session_id: &str,
        turn_id: &TurnId,
        cwd: &str,
    ) -> Option<(
        rsi_workspace_review_api::Scope,
        String,
        Vec<rsi_workspace_review_api::FileChange>,
    )> {
        let sid = SessionId::new(session_id).ok()?;
        let coords = self
            .workspace_files
            .resolve_session_coordinates(caller, session_id)
            .await
            .ok()
            .or_else(|| {
                rsi_execution::ExecutionCoordinates::new(
                    rsi_execution::ExecutionLocation::Local,
                    cwd,
                )
                .ok()
            })?;
        let scope = rsi_workspace_review_api::Scope {
            workspace: WorkspaceKey::from_coordinates(&coords),
            conversation: rsi_workspace_review_api::ConversationIdentity::Native(sid),
        };
        let mut after = None;
        let mut matched_id = None;
        loop {
            let req = rsi_workspace_review_api::Request::List {
                scope: scope.clone(),
                after,
            };
            let reply = call_review(&self.dispatch, caller, &req).await.ok()?;
            let rsi_workspace_review_api::Reply::Summaries { items, next } = reply else {
                break;
            };
            for item in items {
                if item.turn.as_ref() == Some(turn_id) {
                    matched_id = Some(item.id);
                    break;
                }
            }
            if matched_id.is_some() || next.is_none() {
                break;
            }
            after = next;
        }
        let interval_id = matched_id?;
        let mut all_files = Vec::new();
        let mut offset = 0;
        loop {
            let req = rsi_workspace_review_api::Request::Files {
                scope: scope.clone(),
                id: interval_id.clone(),
                offset,
            };
            let reply = call_review(&self.dispatch, caller, &req).await.ok()?;
            let rsi_workspace_review_api::Reply::Files {
                files, has_more, ..
            } = reply
            else {
                return None;
            };
            let batch_len = files.len();
            all_files.extend(files);
            if has_more && batch_len > 0 {
                offset += batch_len;
            } else {
                break;
            }
        }
        let _ = &self.workspaces;
        Some((scope, interval_id, all_files))
    }

    pub async fn read_attachment_base64(&self, request: &Value) -> Result<Value, RemoteError> {
        self.workspace_files.read_attachment_base64(request).await
    }
}

fn search_warm_projection(
    guard: &ProjectedSession,
    custom_title: Option<&str>,
    needle_lower: &str,
) -> Option<(String, usize)> {
    let mut match_count = 0usize;
    let mut latest_snippet: Option<String> = None;

    if let Some(title) = custom_title.or_else(|| guard.title_current.as_str())
        && title.to_lowercase().contains(needle_lower)
    {
        match_count += 1;
        latest_snippet = Some(truncate_chars(title, 240));
    }

    for &seq in guard.surface_nodes.iter().rev() {
        let Some(ev) = guard.events.get(seq) else {
            continue;
        };
        let ty = ev.get("type").and_then(Value::as_str).unwrap_or("");
        if ty != "user/message" && ty != "assistant/message" {
            continue;
        }
        let msg = if ty == "user/message" {
            ev.get("data")
        } else {
            ev.get("data").and_then(|d| d.get("message"))
        };
        if let Some(m) = msg {
            let text = extract_text_preview(m);
            if text.to_lowercase().contains(needle_lower) {
                match_count += 1;
                if latest_snippet.is_none() || match_count == 1 {
                    latest_snippet = Some(truncate_chars(&text, 240));
                }
            }
        }
    }
    latest_snippet.map(|s| (s, match_count.max(1)))
}

fn build_follow_opening(
    live_slot: &SessionLiveSlot,
    proj_arc: &Mutex<ProjectedSession>,
    before_seq: Option<u64>,
    max_messages: usize,
    through_seq: Option<i64>,
    turn_window: Option<&Value>,
    want_assistant: bool,
) -> Result<(Value, i64, u64, broadcast::Receiver<Value>), RemoteError> {
    let guard = proj_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ast = live_slot
        .assistant
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let follow_rx = live_slot.follow_tx.subscribe();
    let page = paginate_projected(&guard, before_seq, max_messages, through_seq, turn_window)?;
    let cursor = page.get("cursor").and_then(Value::as_i64).unwrap_or(-1);
    let mut snap = json!({
        "type": "snapshot",
        "header": guard.dsh_header(),
        "projections": {
            "asOfSeq": guard.cursor(),
            "values": guard.projection_values(),
        },
        "cursor": cursor,
        "records": page.get("records").cloned().unwrap_or_else(|| json!([])),
        "hasMore": page.get("hasMore").cloned().unwrap_or_else(|| json!(false)),
    });
    let mut rev = 0;
    if want_assistant {
        rev = ast.revision;
        snap["assistantStream"] = ast.snapshot_json();
    }
    Ok((snap, cursor, rev, follow_rx))
}

fn try_recover_lagged_events(
    live_slot: &SessionLiveSlot,
    proj_arc: &Mutex<ProjectedSession>,
    next_seq: i64,
    want_assistant: bool,
    last_rev: u64,
) -> Option<Vec<Value>> {
    let guard = proj_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if want_assistant {
        let ast = live_slot
            .assistant
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ast.revision != last_rev {
            // Assistant-stream revision jumped; close stream so client reconnects in a new generation!
            return None;
        }
    }
    let start = next_seq.max(0) as usize;
    let remaining = guard.events.len().saturating_sub(start);
    if remaining > LAG_EVENT_REPLAY_CAP {
        return None;
    }
    if start < guard.events.len() {
        Some(guard.events[start..].to_vec())
    } else {
        Some(Vec::new())
    }
}

async fn call_review(
    dispatch: &Arc<dyn ApiDispatch>,
    caller: &CallOrigin,
    req: &rsi_workspace_review_api::Request,
) -> Result<rsi_workspace_review_api::Reply, String> {
    let spec = req.spec();
    let invocation = dispatch
        .admit(&spec.call(), caller.clone())
        .map_err(|e| e.to_string())?;
    let bytes = dispatch
        .input_budget(spec.class)
        .encode(req, spec.maximum_request_bytes)
        .map_err(|e| e.to_string())?;
    match invocation.invoke(bytes).await.map_err(|e| e.to_string())? {
        rsi_api_protocol::ApiOutput::Reply(msg) => {
            serde_json::from_slice(msg.json.as_bytes()).map_err(|e| e.to_string())
        }
        _ => Err("unexpected non-reply output".into()),
    }
}

/// Formats `ApprovalRequest` into DSH `0.2.3-alpha.3` `ApprovalRequestEvent` (`R14`).
pub(crate) fn approval_request_to_dsh(approval: &ApprovalRequest) -> Value {
    let tool_name = approval
        .action
        .strip_prefix("run tool ")
        .unwrap_or(&approval.action);
    let mut reason = approval.reason.clone();
    if let Some(review) = &approval.review
        && reason.trim().is_empty()
    {
        reason = format!(
            "{} in {}",
            tool_name,
            if review.cwd.is_empty() { "workspace" } else { review.cwd.as_str() }
        );
    }
    let mut payload = json!({
        "toolName": tool_name,
        "callId": approval.subject.effect_id(),
    });
    if !reason.trim().is_empty() {
        payload["reason"] = json!(reason);
        payload["displayReason"] = json!({ "en": reason });
    }
    payload
}

/// Decodes DSH `ApprovalOutcome` (`"allowed-once"` | `"rejected"`) into `ApprovalDecision` (`R14`).
pub(crate) fn dsh_reply_to_approval_decision(reply: &Value) -> ApprovalDecision {
    if let Some(s) = reply.as_str() {
        return match s {
            "allowed-once" | "allow-once" | "allow" | "approved" => ApprovalDecision::AllowOnce,
            _ => ApprovalDecision::Deny,
        };
    }
    let approved = reply
        .get("approved")
        .and_then(Value::as_bool)
        .or_else(|| {
            reply.get("decision").and_then(Value::as_str).map(|d| {
                matches!(d, "allowed-once" | "allow-once" | "allow" | "approved")
            })
        })
        .unwrap_or(false);
    if approved {
        ApprovalDecision::AllowOnce
    } else {
        ApprovalDecision::Deny
    }
}

/// Formats `QuestionRequest` into DSH `0.2.3-alpha.3` `AskUserQuestionRequestEvent` (`R14`).
pub(crate) fn question_request_to_dsh(question: &QuestionRequest) -> Value {
    let questions_wire: Vec<Value> = if let Some(review) = &question.review {
        question
            .questions
            .iter()
            .map(|q| {
                let opts: Vec<Value> = review
                    .choices
                    .iter()
                    .map(|c| {
                        json!({
                            "label": c.label,
                            "description": c.id,
                        })
                    })
                    .collect();
                json!({
                    "id": q.id,
                    "question": q.prompt,
                    "options": opts,
                    "multiSelect": false,
                })
            })
            .collect()
    } else {
        question
            .questions
            .iter()
            .map(|q| {
                let opts: Vec<Value> = q
                    .options
                    .iter()
                    .map(|label| json!({ "label": label }))
                    .collect();
                let mut item = json!({
                    "id": q.id,
                    "question": q.prompt,
                    "multiSelect": false,
                });
                if !opts.is_empty() {
                    item["options"] = Value::Array(opts);
                }
                item
            })
            .collect()
    };
    json!({
        "questions": questions_wire,
    })
}

/// Decodes DSH `AskUserQuestionAnswer` (`{ answers: [{ id, selected, custom }] }`) into native
/// `QuestionAnswer` (`R14`).
pub(crate) fn dsh_reply_to_question_answer(
    question: &QuestionRequest,
    reply: &Value,
) -> Option<QuestionAnswer> {
    if let Ok(direct) = serde_json::from_value::<QuestionAnswer>(reply.clone()) {
        return Some(direct);
    }
    let answers_arr = reply.get("answers").and_then(Value::as_array)?;
    if let Some(review) = &question.review {
        let q0 = question.questions.first()?;
        let item = answers_arr
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(q0.id.as_str()))
            .or_else(|| answers_arr.first())?;
        let selected_label = item
            .get("selected")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)?;
        let choice = review
            .choices
            .iter()
            .find(|c| c.label == selected_label || c.id == selected_label)?;
        let feedback = item
            .get("custom")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let wire = json!({
            "review": {
                "binding": review.binding,
                "choice_id": choice.id,
                "feedback": feedback,
            },
            "answers": [],
        });
        return serde_json::from_value::<QuestionAnswer>(wire).ok();
    }

    let mut mapped = Vec::with_capacity(question.questions.len());
    for (idx, q) in question.questions.iter().enumerate() {
        let item = answers_arr
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(q.id.as_str()))
            .or_else(|| answers_arr.get(idx));
        let custom = item
            .and_then(|a| a.get("custom"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let answer_text = if let Some(c) = custom {
            c.to_owned()
        } else if let Some(sel) = item
            .and_then(|a| a.get("selected"))
            .and_then(Value::as_array)
        {
            let joined: Vec<&str> = sel
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if joined.is_empty() {
                "(skipped)".to_owned()
            } else {
                joined.join(", ")
            }
        } else {
            "(skipped)".to_owned()
        };
        mapped.push(answer_text);
    }
    serde_json::from_value::<QuestionAnswer>(json!({ "answers": mapped })).ok()
}

fn spawn_approval_waterfall(
    hub: Arc<EventHub>,
    handle: Arc<dyn SessionHandle>,
    session_id: String,
    approval: ApprovalRequest,
    stop: CancellationToken,
) {
    tokio::spawn(async move {
        let payload = approval_request_to_dsh(&approval);
        let Some(reply) = hub
            .ask_waterfall(&session_id, "approval/request", payload, stop)
            .await
        else {
            return;
        };
        let decision = dsh_reply_to_approval_decision(&reply);
        if let Ok(owner) = SessionId::new(approval.subject.session_id()) {
            let _ = handle.answer_approval(&owner, &approval.id, decision).await;
        }
    });
}

fn spawn_question_waterfall(
    hub: Arc<EventHub>,
    handle: Arc<dyn SessionHandle>,
    session_id: String,
    question: QuestionRequest,
    stop: CancellationToken,
) {
    tokio::spawn(async move {
        let payload = question_request_to_dsh(&question);
        let Some(reply) = hub
            .ask_waterfall(&session_id, "user-questions/request", payload, stop)
            .await
        else {
            return;
        };
        if let Some(answer) = dsh_reply_to_question_answer(&question, &reply) {
            let _ = handle.answer_question(&question.id, answer).await;
        }
    });
}

fn extract_address_session_id(request: &Value) -> Result<String, RemoteError> {
    if let Some(sid) = request.get("sessionId").and_then(Value::as_str) {
        return Ok(sid.to_owned());
    }
    if let Some(addr) = request.get("address") {
        let kind = addr.get("kind").and_then(Value::as_str).unwrap_or("session");
        if kind == "session"
            && let Some(sid) = addr.get("sessionId").and_then(Value::as_str)
        {
            return Ok(sid.to_owned());
        }
        if kind == "subagent"
            && let Some(cid) = addr.get("childSessionId").and_then(Value::as_str)
        {
            return Ok(cid.to_owned());
        }
    }
    Err(RemoteError::bad_request("missing session address"))
}

fn paginate_projected(
    guard: &ProjectedSession,
    before_seq: Option<u64>,
    max_messages: usize,
    through_seq: Option<i64>,
    turn_window: Option<&Value>,
) -> Result<Value, RemoteError> {
    let obs_cursor = guard.cursor();
    let cursor = match through_seq {
        None => obs_cursor,
        Some(-1) => -1,
        Some(t) if t >= 0 && t <= obs_cursor => t,
        Some(t) => {
            return Err(RemoteError::bad_request(format!(
                "session history cut {t} exceeds {obs_cursor}"
            )));
        }
    };
    if cursor < 0 {
        return Ok(json!({
            "cursor": -1,
            "records": [],
            "hasMore": false,
        }));
    }
    let through_len = (cursor + 1) as usize;
    let end = match before_seq {
        Some(b) => through_len.min(b as usize),
        None => through_len,
    };
    let min_msgs = turn_window
        .and_then(|w| w.get("minMessages"))
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    let min_turns = turn_window
        .and_then(|w| w.get("minTurns"))
        .and_then(Value::as_u64)
        .map(|v| v as usize);

    let mut count = 0_usize;
    let mut turns = 0_usize;
    let mut cut = 0_usize;

    for idx in (0..end).rev() {
        let ev = &guard.events[idx];
        let ty = ev.get("type").and_then(Value::as_str).unwrap_or("");
        if let (Some(mm), Some(mt)) = (min_msgs, min_turns)
            && ty == "turn/start"
        {
            turns += 1;
            if count >= mm && turns >= mt {
                cut = idx;
                break;
            }
        }
        let is_msg = (ty == "user/message" || ty == "assistant/message")
            && ev.get("surfaceOp").and_then(Value::as_str) == Some("append");
        if !is_msg {
            continue;
        }
        count += 1;
        let mut group_start = idx;
        if let Some(srcs) = ev.get("sourceEventSeqs").and_then(Value::as_array) {
            for s in srcs {
                if let Some(sv) = s.as_u64()
                    && (sv as usize) < group_start
                {
                    group_start = sv as usize;
                }
            }
        }
        if count >= max_messages.max(1) {
            cut = group_start;
            break;
        }
    }

    let records: Vec<Value> = guard.events[cut..end]
        .iter()
        .map(|ev| json!({ "type": "event", "event": ev }))
        .collect();
    Ok(json!({
        "cursor": cursor,
        "records": records,
        "hasMore": cut > 0,
    }))
}

fn parse_unified_diff_to_dsh(path: &str, raw_diff: &str) -> Value {
    let mut hunks = Vec::new();
    let mut cur_hunk: Option<(u64, u64, u64, u64, Vec<String>)> = None;
    for line in raw_diff.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some((os, ol, ns, nl, lines)) = cur_hunk.take() {
                hunks.push(json!({
                    "oldStart": os,
                    "oldLines": ol,
                    "newStart": ns,
                    "newLines": nl,
                    "lines": lines,
                }));
            }
            let header_part = rest.split(" @@").next().unwrap_or("");
            let mut parts = header_part.split_whitespace();
            let (os, ol) = parse_hunk_range(parts.next().unwrap_or("-1,0"));
            let (ns, nl) = parse_hunk_range(parts.next().unwrap_or("+1,0"));
            cur_hunk = Some((os, ol, ns, nl, Vec::new()));
        } else if let Some((_, _, _, _, lines)) = &mut cur_hunk
            && (line.starts_with('+')
                || line.starts_with('-')
                || line.starts_with(' ')
                || line.starts_with('\\'))
        {
            lines.push(line.to_owned());
        }
    }
    if let Some((os, ol, ns, nl, lines)) = cur_hunk {
        hunks.push(json!({
            "oldStart": os,
            "oldLines": ol,
            "newStart": ns,
            "newLines": nl,
            "lines": lines,
        }));
    }
    json!({
        "kind": "patch",
        "path": path,
        "hunks": hunks,
    })
}

fn parse_hunk_range(spec: &str) -> (u64, u64) {
    let trimmed = spec.trim_start_matches(['-', '+']);
    if let Some((start, count)) = trimmed.split_once(',') {
        (start.parse().unwrap_or(1), count.parse().unwrap_or(0))
    } else {
        (trimmed.parse().unwrap_or(1), 1)
    }
}

fn render_session_markdown(guard: &ProjectedSession) -> String {
    let mut out = String::new();
    let title = guard
        .title_current
        .as_str()
        .unwrap_or_else(|| guard.session_id.as_str());
    out.push_str("# ");
    out.push_str(title);
    out.push_str("\n\n");
    for &seq in &guard.surface_nodes {
        let Some(ev) = guard.events.get(seq) else {
            continue;
        };
        let ty = ev.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            "user/message" => {
                if let Some(data) = ev.get("data") {
                    let text = extract_text_preview(data);
                    if !text.is_empty() {
                        out.push_str("## User\n\n");
                        out.push_str(&text);
                        out.push_str("\n\n");
                    }
                }
            }
            "assistant/message" => {
                if let Some(msg) = ev.get("data").and_then(|d| d.get("message")) {
                    let text = extract_text_preview(msg);
                    if !text.is_empty() {
                        out.push_str("## Assistant\n\n");
                        out.push_str(&text);
                        out.push_str("\n\n");
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn build_single_file_zip(filename: &str, data: &[u8]) -> Vec<u8> {
    let mut crc_hasher = Crc::new();
    crc_hasher.update(data);
    let crc = crc_hasher.sum();
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    let _ = encoder.write_all(data);
    let compressed = encoder.finish().unwrap_or_default();
    let name_bytes = filename.as_bytes();
    let comp_len = compressed.len() as u32;
    let uncomp_len = data.len() as u32;
    let name_len = name_bytes.len() as u16;

    let mut out = Vec::with_capacity(compressed.len() + 160);
    // Local file header
    out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&8_u16.to_le_bytes()); // Deflate
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&uncomp_len.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(&compressed);

    let cd_offset = out.len() as u32;
    // Central directory header
    out.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&8_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&uncomp_len.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(name_bytes);
    let cd_size = (out.len() as u32) - cd_offset;

    // End of central directory
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    let q = query?;
    for pair in url::form_urlencoded::parse(q.as_bytes()) {
        if pair.0 == key {
            return Some(pair.1.into_owned());
        }
    }
    None
}

fn parse_session_seq_query(query: Option<&str>) -> Option<(String, usize)> {
    let sid = query_param(query, "sessionId").filter(|s| !s.is_empty())?;
    let seq = query_param(query, "seq")?.parse::<usize>().ok()?;
    Some((sid, seq))
}

fn parse_session_seq_index_query(query: Option<&str>) -> Option<(String, usize, usize)> {
    let (sid, seq) = parse_session_seq_query(query)?;
    let index = query_param(query, "index")?.parse::<usize>().ok()?;
    Some((sid, seq, index))
}

fn plain_response(status: StatusCode, text: &str) -> Response<ApplicationBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(application_body_bytes(Bytes::from(text.to_owned())))
        .expect("valid plain response")
}

fn json_no_store_response(value: &Value) -> Response<ApplicationBody> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"null".to_vec());
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(application_body_bytes(Bytes::from(body)))
        .expect("valid json response")
}

fn format_session_reference_candidate(
    sid: &str,
    title: &str,
    cwd: Option<&str>,
    current_cwd: Option<&str>,
    created_at: u64,
) -> Value {
    let label = if title.is_empty() { sid } else { title };
    let escaped_label = label.replace('\\', "\\\\").replace(']', "\\]");
    let sid_json = serde_json::to_string(sid).unwrap_or_else(|_| format!("\"{sid}\""));
    let encoded_uri = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        sid_json.as_bytes(),
    );
    let mention = format!("@[{escaped_label}](dsh-session:{encoded_uri})");
    let same_workspace = matches!((cwd, current_cwd), (Some(a), Some(b)) if a == b);
    let mut row = json!({
        "sessionId": sid,
        "label": label,
        "displayTitle": label,
        "sameWorkspace": same_workspace,
        "createdAt": created_at,
        "mention": mention,
    });
    if let Some(c) = cwd {
        row["cwd"] = json!(c);
    }
    row
}

fn inbox_entry_wire(entry: &PendingQueueEntry) -> Value {
    json!({
        "id": entry.wire_id,
        "role": "user",
        "source": entry.wire_source,
        "content": entry.content,
    })
}

fn estimate_event_text_bytes(ev: &Value) -> usize {
    let Some(data) = ev.get("data") else {
        return 0;
    };
    let blocks = data
        .get("content")
        .and_then(Value::as_array)
        .or_else(|| {
            data.get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
        });
    let Some(blocks) = blocks else {
        return 0;
    };
    let mut bytes = 0usize;
    for block in blocks {
        if let Some(t) = block.get("text").and_then(Value::as_str) {
            bytes += t.len();
        }
        if let Some(a) = block.get("arguments").and_then(Value::as_str) {
            bytes += a.len();
        }
    }
    bytes
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn is_fact_flush_boundary(body: &SessionFactBody) -> bool {
    matches!(
        body,
        SessionFactBody::ModelStarted { .. }
            | SessionFactBody::ToolStarted { .. }
            | SessionFactBody::ManualCompaction {
                event: ManualCompactionEvent::Started | ManualCompactionEvent::Installed,
                ..
            }
            | SessionFactBody::ContextCompactionInstalled { .. }
            | SessionFactBody::PluginContextCompacted { .. }
    )
}

fn is_control_flush_boundary(
    body: &AgentControlRecordBody,
    proj_arc: &Arc<Mutex<ProjectedSession>>,
    is_first: bool,
) -> bool {
    match body {
        AgentControlRecordBody::TurnBoundaryRecorded { .. }
        | AgentControlRecordBody::ActivationSettled { .. }
        | AgentControlRecordBody::WaitParked { .. }
        | AgentControlRecordBody::DomainStateCommitted { .. }
        | AgentControlRecordBody::WorkingDirectoryChanged { .. }
        | AgentControlRecordBody::WorkspaceChangesRecorded { .. }
        | AgentControlRecordBody::MessageFeedbackChanged { .. }
        | AgentControlRecordBody::MessageDiscarded { .. }
        | AgentControlRecordBody::MessageSuccessor { .. }
        | AgentControlRecordBody::MessagePromoted { .. }
        | AgentControlRecordBody::MessageAccepted {
            target: MessageTarget::NextStep,
            ..
        } => true,
        AgentControlRecordBody::MessageAccepted {
            target: MessageTarget::NextTurn,
            ..
        } => {
            if !is_first {
                true
            } else {
                let g = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                g.turn_id.is_some() || !g.inbox.is_empty()
            }
        }
        _ => false,
    }
}

fn is_observation_flush_boundary(
    obs: &SessionObservation,
    proj_arc: &Arc<Mutex<ProjectedSession>>,
    is_first: bool,
) -> bool {
    match obs {
        SessionObservation::Fact { fact, .. } => is_fact_flush_boundary(fact.body()),
        SessionObservation::Control { record, .. } => {
            is_control_flush_boundary(record.body(), proj_arc, is_first)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{
        ActivationId, AgentPresetId, FrozenAgentSettings, MessageDelivery, MessageId,
        MessageOptions, StepId,
    };

    #[test]
    fn inbox_splice_events_advance_cursor_and_preserve_slot_id_across_successor() {
        let sid = SessionId::new("session-inbox-test").unwrap();
        let header = SessionHeader::new_local(
            sid.clone(),
            1_700_000_000_000,
            "/workspace",
            AgentPresetId::new("standard").unwrap(),
            FrozenAgentSettings::new(
                "default",
                "system",
                rsi_ai_protocol::ModelRef::new("live", "deepseek-chat").unwrap(),
                rsi_sandbox::SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        let mut projected = ProjectedSession::new(header);
        assert_eq!(projected.cursor(), -1);

        let idle_mid = MessageId::new("msg-idle-1").unwrap();
        let idle_accepted = AgentControlRecord::new(
            1,
            1_700_000_000_005,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: idle_mid.clone(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "Idle prompt".into(),
                    }],
                    options: MessageOptions::default(),
                },
                delivery: MessageDelivery::NextTurn,
                bound_turn_id: None,
                root_session_id: sid.clone(),
                target: MessageTarget::NextTurn,
                wake_required: true,
            },
        )
        .unwrap();
        projected.apply_control(&idle_accepted);
        assert_eq!(projected.cursor(), -1);

        let idle_claimed = AgentControlRecord::new(
            2,
            1_700_000_000_006,
            AgentControlRecordBody::MessageClaimed {
                message_id: idle_mid,
                activation_id: ActivationId::new("act-0").unwrap(),
                turn_id: TurnId::new("turn-0").unwrap(),
                step_id: StepId::new("step-0").unwrap(),
                claimed_fact_seq: 1,
            },
        )
        .unwrap();
        projected.apply_control(&idle_claimed);
        assert_eq!(projected.cursor(), -1);

        projected.turn_id = Some("turn-active".into());
        let mid1 = MessageId::new("msg-q-1").unwrap();
        let original_slot = QueueSlot::initial(&mid1, 1_700_000_000_010, 3).id;
        let accepted1 = AgentControlRecord::new(
            3,
            1_700_000_000_010,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: mid1.clone(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "Original text".into(),
                    }],
                    options: MessageOptions::default(),
                },
                delivery: MessageDelivery::NextTurn,
                bound_turn_id: None,
                root_session_id: sid.clone(),
                target: MessageTarget::NextTurn,
                wake_required: true,
            },
        )
        .unwrap();
        projected.apply_control(&accepted1);
        assert_eq!(projected.inbox["msg-q-1"].slot_id, original_slot);

        // Simulate `Replace`: `MessageAccepted(mid2)` followed by `MessageSuccessor(mid1 -> mid2)`!
        let mid2 = MessageId::new("msg-q-2").unwrap();
        let accepted2 = AgentControlRecord::new(
            4,
            1_700_000_000_015,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: mid2.clone(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "Edited text".into(),
                    }],
                    options: MessageOptions::default(),
                },
                delivery: MessageDelivery::NextTurn,
                bound_turn_id: None,
                root_session_id: sid,
                target: MessageTarget::NextTurn,
                wake_required: true,
            },
        )
        .unwrap();
        projected.apply_control(&accepted2);
        let succ = AgentControlRecord::new(
            5,
            1_700_000_000_016,
            AgentControlRecordBody::MessageSuccessor {
                predecessor_id: mid1,
                successor_id: mid2,
                slot: rsi_agent_session_protocol::QueueSlot {
                    id: original_slot.clone(),
                    timestamp_ms: 1_700_000_000_010,
                    control_seq: 3,
                },
            },
        )
        .unwrap();
        projected.apply_control(&succ);
        assert!(!projected.inbox.contains_key("msg-q-1"));
        assert_eq!(projected.inbox["msg-q-2"].slot_id, original_slot);
    }

    #[test]
    fn cursor_ordered_control_replay_matches_live_interleaving() {
        let sid = SessionId::new("session-r18-test").unwrap();
        let header = SessionHeader::new_local(
            sid.clone(),
            1_700_000_000_000,
            "/workspace",
            AgentPresetId::new("standard").unwrap(),
            FrozenAgentSettings::new(
                "default",
                "system",
                rsi_ai_protocol::ModelRef::new("live", "deepseek-chat").unwrap(),
                rsi_sandbox::SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap();

        let t1 = TurnId::new("turn-1").unwrap();
        let f1 = SessionFact::new(
            1,
            100,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: t1.clone(),
                text: "Hello".into(),
                model: None,
                sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap();
        let f2 = SessionFact::new(
            2,
            200,
            SessionFactBody::TurnTerminal {
                turn_id: t1.clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();
        // Control committed at `fact_cursor = 1` (while `turn-1` is open!)
        let c1 = AgentControlRecord::new(
            1,
            150,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: MessageId::new("msg-during-t1").unwrap(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "Queued while running".into(),
                    }],
                    options: MessageOptions::default(),
                },
                delivery: MessageDelivery::NextTurn,
                bound_turn_id: None,
                root_session_id: sid,
                target: MessageTarget::NextTurn,
                wake_required: true,
            },
        )
        .unwrap();

        let mut live = ProjectedSession::new(header.clone());
        live.apply_fact(&f1);
        live.enqueue_or_apply_control(1, c1.clone());
        live.apply_fact(&f2);

        // Simulate paged arrival where `c1` (with `fact_cursor = 1`) is buffered BEFORE `f1`!
        let mut paged = ProjectedSession::new(header);
        paged.enqueue_or_apply_control(1, c1);
        paged.apply_fact(&f1);
        paged.apply_fact(&f2);

        assert_eq!(live.events, paged.events);
    }

    #[test]
    fn dsh_approval_and_question_translations_round_trip_stock_ui_shapes() {
        assert_eq!(
            dsh_reply_to_approval_decision(&json!("allowed-once")),
            ApprovalDecision::AllowOnce
        );
        assert_eq!(
            dsh_reply_to_approval_decision(&json!("rejected")),
            ApprovalDecision::Deny
        );

        let qreq: QuestionRequest = serde_json::from_value(json!({
            "id": "qreq-1",
            "session_id": "s-1",
            "turn_id": "t-1",
            "questions": [{
                "id": "q1",
                "prompt": "Pick target?",
                "options": ["Windows", "Linux"]
            }]
        }))
        .unwrap();
        let wire = question_request_to_dsh(&qreq);
        assert_eq!(wire["questions"][0]["question"], "Pick target?");
        assert_eq!(wire["questions"][0]["options"][0]["label"], "Windows");

        let ans = dsh_reply_to_question_answer(
            &qreq,
            &json!({
                "answers": [{
                    "id": "q1",
                    "selected": ["Linux"]
                }]
            }),
        )
        .unwrap();
        assert_eq!(ans.answers, vec!["Linux"]);
    }

    #[test]
    fn zip_export_uses_flate2_crc_and_valid_headers() {
        let zip = build_single_file_zip("session.v4.jsonl", b"{\"type\":\"session\"}\n");
        assert!(zip.starts_with(&0x0403_4b50_u32.to_le_bytes()));
        assert!(zip.len() > 40);
    }

    #[tokio::test]
    async fn inherited_fork_projection_retains_cut_prefix_and_clears_unclaimed_parent_inbox() {
        let store = Arc::new(rsi_agent_testkit::MemoryStore::new());
        let settings = FrozenAgentSettings::new(
            "default",
            "system",
            rsi_ai_protocol::ModelRef::new("live", "deepseek-chat").unwrap(),
            rsi_sandbox::SandboxMode::WorkspaceWrite,
            false,
        )
        .unwrap();
        let parent_id = SessionId::new("parent-fork-src").unwrap();
        let parent_hdr = SessionHeader::new_local(
            parent_id.clone(),
            1_700_000_000_000,
            "/workspace",
            AgentPresetId::new("standard").unwrap(),
            settings,
        )
        .unwrap();

        let t1 = TurnId::new("turn-1").unwrap();
        let t2 = TurnId::new("turn-2").unwrap();
        let f1 = SessionFact::new(
            1,
            100,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: t1.clone(),
                text: "First turn prompt".into(),
                model: None,
                sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap();
        let f_step = SessionFact::new(
            2,
            120,
            SessionFactBody::StepStarted {
                turn_id: t1.clone(),
                step_id: StepId::new("step-1").unwrap(),
            },
        )
        .unwrap();
        let f2 = SessionFact::new(
            3,
            200,
            SessionFactBody::TurnTerminal {
                turn_id: t1.clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();
        let f3 = SessionFact::new(
            4,
            300,
            SessionFactBody::TurnAccepted {
                reasoning_effort: None,
                turn_id: t2.clone(),
                text: "Second turn prompt after fork cut".into(),
                model: None,
                sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                require_approval: false,
            },
        )
        .unwrap();
        let f4 = SessionFact::new(
            5,
            400,
            SessionFactBody::TurnTerminal {
                turn_id: t2.clone(),
                outcome: TurnOutcome::Completed,
                result: None,
            },
        )
        .unwrap();

        let c_unclaimed = AgentControlRecord::new(
            1,
            150,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: MessageId::new("msg-unclaimed").unwrap(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "Unclaimed parent queue item".into(),
                    }],
                    options: MessageOptions::default(),
                },
                delivery: MessageDelivery::NextTurn,
                bound_turn_id: None,
                root_session_id: parent_id.clone(),
                target: MessageTarget::NextTurn,
                wake_required: true,
            },
        )
        .unwrap();
        let c_b1 = AgentControlRecord::new(
            2,
            200,
            AgentControlRecordBody::TurnBoundaryRecorded {
                turn_id: t1.clone(),
                terminal_fact_seq: 3,
            },
        )
        .unwrap();
        let c_b2 = AgentControlRecord::new(
            3,
            400,
            AgentControlRecordBody::TurnBoundaryRecorded {
                turn_id: t2.clone(),
                terminal_fact_seq: 5,
            },
        )
        .unwrap();

        rsi_agent_store_protocol::SessionStore::commit_agent(
            store.as_ref(),
            rsi_agent_store_protocol::AtomicAgentCommit {
                sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                    session_id: parent_id.clone(),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    header: Some(parent_hdr.clone()),
                    facts: vec![
                        Arc::new(f1.clone()),
                        Arc::new(f_step.clone()),
                        Arc::new(f2.clone()),
                    ],
                    controls: vec![c_unclaimed.clone(), c_b1],
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            },
        )
        .await
        .unwrap();
        rsi_agent_store_protocol::SessionStore::commit_agent(
            store.as_ref(),
            rsi_agent_store_protocol::AtomicAgentCommit {
                sessions: vec![rsi_agent_store_protocol::AtomicSessionAppend {
                    session_id: parent_id.clone(),
                    expected_fact_seq: 3,
                    expected_control_seq: 2,
                    header: None,
                    facts: vec![Arc::new(f3), Arc::new(f4)],
                    controls: vec![c_b2],
                }],
                required_active_activations: Vec::new(),
                quiescent_descendants_of: None,
            },
        )
        .await
        .unwrap();

        let boundary = rsi_agent_store_protocol::SessionStore::resolve_fork_boundary(
            store.as_ref(),
            &parent_id,
            &rsi_agent_session_protocol::ForkPoint::through(&t1),
            rsi_agent_session_protocol::ForkTurnSelection::All,
        )
        .await
        .unwrap();
        let child_hdr = parent_hdr
            .forked_independent(
                SessionId::new("child-fork-dst").unwrap(),
                1_700_000_000_500,
                rsi_agent_session_protocol::HistoryOrigin {
                    parent_session_id: parent_id,
                    parent_header_fingerprint: parent_hdr.fingerprint().unwrap(),
                    point: rsi_agent_session_protocol::ForkPoint::through(&t1),
                    resolved_after_seq: boundary.resolved_after_seq,
                    resolved_terminal_seq: boundary.resolved_terminal_seq,
                    terminal_prefix_sha256: boundary.terminal_prefix_sha256,
                    resolved_terminal_control_seq: boundary.resolved_terminal_control_seq,
                    requested_turns: rsi_agent_session_protocol::ForkTurnSelection::All,
                    effective_turns: boundary.effective_turns,
                },
            )
            .unwrap();

        let intervals =
            rsi_agent_store_protocol::capture_inherited_intervals(store.as_ref(), &child_hdr)
                .await
                .unwrap();
        assert_eq!(intervals.len(), 1);
        let origin = intervals[0].source.history_origin().unwrap();
        assert_eq!(origin.resolved_terminal_seq, 3);
        assert_eq!(origin.resolved_terminal_control_seq, 2);

        let proj_arc = Arc::new(Mutex::new(ProjectedSession::new(child_hdr)));
        // Replay inherited Turn 1 (`f1`, `f_step`, `c_unclaimed`, `f2`) and verify Turn 2 (`f3`, `f4`) is absent & inbox cleared!
        {
            let mut g = proj_arc.lock().unwrap();
            g.apply_fact(&f1);
            g.apply_fact(&f_step);
            assert_eq!(g.claimed_inputs.len(), 1);
            let serialized_inputs = serde_json::to_string(&g.claimed_inputs[0].messages).unwrap();
            assert!(serialized_inputs.contains("First turn prompt"));
            assert!(!serialized_inputs.contains("Second turn prompt after fork cut"));
            g.apply_control(&c_unclaimed);
            assert!(!g.inbox.is_empty());
            g.apply_fact(&f2);
            g.fact_cursor = 0;
            g.control_cursor = 0;
            g.inbox.clear();
        }
        let g = proj_arc.lock().unwrap();
        assert!(g.cursor() >= 0);
        assert!(g.inbox.is_empty());
        assert_eq!(g.turn, 1);
        let serialized_events = serde_json::to_string(&g.events).unwrap();
        assert!(serialized_events.contains("\"turn/start\""));
        assert!(serialized_events.contains("\"turn/end\""));
        assert!(!serialized_events.contains("\"turn\":2"));
    }

    #[test]
    fn draft_and_published_permission_and_plan_snapshots_advance_cursor_and_emit_projection_frames()
    {
        use rsi_agent_session_protocol::{
            ContributionId, ProjectionEntry, ProjectionValue,
        };

        let sid = SessionId::new("session-draft-perm").unwrap();
        let header = SessionHeader::new_local(
            sid.clone(),
            1_700_000_000_000,
            "/workspace",
            AgentPresetId::new("standard").unwrap(),
            FrozenAgentSettings::new(
                "default",
                "system",
                rsi_ai_protocol::ModelRef::new("live", "deepseek-chat").unwrap(),
                rsi_sandbox::SandboxMode::WorkspaceWrite,
                false,
            )
            .unwrap(),
        )
        .unwrap();
        let hdr_sha = header.fingerprint().unwrap();
        let gen_sha = "b".repeat(64);

        let mut projected = ProjectedSession::new(header);
        projected.init_published_proj_if_empty();
        assert_eq!(projected.cursor(), -1);
        assert_eq!(projected.permissions_current, json!("workspace-write"));

        let snap1 = SessionProjectionSnapshot::new(
            sid.clone(),
            hdr_sha.clone(),
            gen_sha.clone(),
            ProjectionCursor::Draft { revision: 1 },
            vec![
                ProjectionEntry::value(
                    ContributionId::new(SessionPermission::VIEW).unwrap(),
                    ProjectionValue::encode(&json!({
                        "preset": "read-only",
                        "sandbox": "read-only",
                        "approval": "ask",
                    }))
                    .unwrap(),
                ),
                ProjectionEntry::value(
                    ContributionId::new(PLAN_POLICY_VIEW).unwrap(),
                    ProjectionValue::encode(&json!({
                        "enabled": true,
                        "allow_tools": [],
                        "review": null,
                    }))
                    .unwrap(),
                ),
            ],
        )
        .unwrap();

        projected.push_custom_event(
            "command/run",
            1_700_000_000_100,
            json!({ "commandId": "cmd-1", "name": "permission", "source": { "kind": "user" } }),
        );
        projected.apply_projection_snapshot(&snap1, 1_700_000_000_100, true);
        projected.push_custom_event(
            "command/done",
            1_700_000_000_100,
            json!({ "commandId": "cmd-1", "kind": "success", "text": "/permission applied." }),
        );

        assert_eq!(projected.cursor(), 3);
        assert_eq!(projected.events[1]["type"], json!("permission/preset"));
        assert_eq!(
            projected.events[1]["data"],
            json!({ "preset": "read-only" })
        );
        assert_eq!(projected.events[2]["type"], json!("plan/mode"));
        assert_eq!(projected.events[2]["data"], json!({ "active": true }));

        let frame1 = projected
            .drain_dirty_projection_frame(sid.as_str())
            .expect("projection frame emitted at strictly advancing seq");
        assert_eq!(frame1["seq"], json!(3));
        let changes1 = frame1["changes"].as_array().unwrap();
        assert!(changes1.contains(&json!({
            "key": "permissions",
            "val": { "currentValue": "read-only" },
        })));
        assert!(changes1.contains(&json!({
            "key": "plan",
            "val": { "active": true, "pending": false },
        })));

        // Switching back to `workspace-write` emits a strictly higher `seq` (> 3) so client `ProjectionValueStore` accepts it.
        let snap2 = SessionProjectionSnapshot::new(
            sid.clone(),
            hdr_sha,
            gen_sha,
            ProjectionCursor::Draft { revision: 2 },
            vec![ProjectionEntry::value(
                ContributionId::new(SessionPermission::VIEW).unwrap(),
                ProjectionValue::encode(&json!({
                    "preset": "workspace-write",
                    "sandbox": "workspace-write",
                    "approval": "ask",
                }))
                .unwrap(),
            )],
        )
        .unwrap();
        projected.apply_projection_snapshot(&snap2, 1_700_000_000_200, true);
        let frame2 = projected
            .drain_dirty_projection_frame(sid.as_str())
            .expect("second switch emits frame at higher seq");
        assert_eq!(frame2["seq"], json!(4));
        assert_eq!(
            frame2["changes"],
            json!([{ "key": "permissions", "val": { "currentValue": "workspace-write" } }])
        );

        // Re-applying the identical snapshot emits neither events nor duplicate frames.
        let before_events = projected.events.len();
        projected.apply_projection_snapshot(&snap2, 1_700_000_000_300, true);
        assert_eq!(projected.events.len(), before_events);
        assert!(projected.drain_dirty_projection_frame(sid.as_str()).is_none());
    }
}
