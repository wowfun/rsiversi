//! Incremental native Rust `SessionFact` / `AgentControlRecord` -> DSH `0.2.3-alpha.3` event & projection engine,
//! live `assistant-stream` / interaction waterfall bridge, `/api/changes.*`, `/api/present.*`, and `/api/session.*`.

use super::{
    mux::{BoxJsonStream, EventHub, RemoteError},
    workspace_files::WorkspaceFileRuntime,
};
use async_stream::stream;
use bytes::Bytes;
use flate2::{Compression, write::DeflateEncoder};
use futures_util::StreamExt as _;
use http::{Method, Response, StatusCode, header};
use rsi_agent_session_protocol::{
    AgentCancelCause, AgentControlRecord, AgentControlRecordBody, AgentMessage,
    AgentMessageContent, AgentMessageSource, CancelReason, DomainMutationSource, EffectId,
    InputMessageSource, ManualCompactionEvent, MessageTarget, ModelAttemptLog,
    ModelEventCursor, ModelEventPurpose, ModelPurpose, ModelSelection, PreparedInput,
    PreparedInputRole, SessionFact, SessionFactBody, SessionHeader, SessionId, SessionPermission,
    StepInputDecision, ToolOrigin, ToolRejection, TurnId, TurnOutcome,
};
use rsi_agent_store_protocol::{SessionStore, StoreError};
use rsi_agent_turn_protocol::{
    ModelLiveStatus, ObservationCursor, SessionObservation, SessionProjections,
};
use rsi_ai_protocol::{ContentDelta, ContentStart, FinishReason, LanguageEvent, TokenUsage};
use rsi_api_http::{ApplicationBody, application_body_bytes, application_body_empty};
use rsi_api_protocol::{ApiDispatch, CallOrigin};
use rsi_approval_protocol::{ApprovalDecision, ApprovalRequest};
use rsi_session_protocol::{AgentSettingsSource, SessionError, SessionHandle, SessionIngress};
use rsi_tools_protocol::ToolContent;
use rsi_user_questions_protocol::{QuestionAnswer, QuestionRequest};
use rsi_workspace_protocol::{WorkspaceIngress, WorkspaceKey};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

const SUMMARY_KEYS: &[&str] = &[
    "modelSelection",
    "agentPreset",
    "goal",
    "plan",
    "title",
    "tokenUsage",
    "userQuestions",
];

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
struct PendingQueueEntry {
    id: String,
    wire_id: String,
    wire_source: Value,
    target: &'static str,
    rpc_id: Option<String>,
    source_kind: String,
    content: Vec<Value>,
    emitted_splice: bool,
    waking_idle: bool,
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
pub(crate) struct ProjectedSession {
    session_id: SessionId,
    header: SessionHeader,
    cwd: String,
    agent_preset: String,
    model_next: Value,
    model_last_used: Value,
    permissions_current: Value,
    goal_current: Value,
    title_current: Value,
    pub(crate) events: Vec<Value>,
    surface_nodes: Vec<usize>,
    fact_cursor: u64,
    control_cursor: u64,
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
    updated_at_ms: u64,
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
        let sandbox = serde_json::to_value(header.settings().sandbox())
            .unwrap_or_else(|_| json!("workspace-write"));
        let created_at = header.created_at_ms();
        Self {
            session_id: header.session_id().clone(),
            header,
            cwd,
            agent_preset: preset,
            model_next: next_model,
            model_last_used: Value::Null,
            permissions_current: sandbox,
            goal_current: Value::Null,
            title_current: Value::Null,
            events: Vec::new(),
            surface_nodes: Vec::new(),
            fact_cursor: 0,
            control_cursor: 0,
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
            updated_at_ms: created_at,
        }
    }

    fn cursor(&self) -> i64 {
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

    fn projection_values(&self) -> Map<String, Value> {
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
        let context_pressure = if self.last_total_tokens > 0 {
            json!({
                "pressureTokens": self.last_total_tokens,
                "projectedTokens": self.last_total_tokens,
                "contextWindow": 128_000,
            })
        } else {
            json!({
                "contextWindow": 128_000,
            })
        };
        let mut map = Map::new();
        map.insert(
            "modelSelection".into(),
            json!({
                "lastUsed": self.model_last_used,
                "next": self.model_next,
            }),
        );
        map.insert("agentPreset".into(), json!(self.agent_preset));
        map.insert("workingDirectory".into(), json!(self.cwd));
        map.insert("goal".into(), self.goal_current.clone());
        map.insert("plan".into(), json!({ "active": false, "pending": false }));
        map.insert(
            "permissions".into(),
            json!({ "currentValue": self.permissions_current }),
        );
        map.insert(
            "inbox".into(),
            json!({
                "next-turn": next_turn_q,
                "next-step": next_step_q,
            }),
        );
        map.insert("subagentCatalog".into(), json!([]));
        map.insert("subagent".into(), Value::Null);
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
        map.insert("title".into(), self.title_current.clone());
        map.insert("turnOutline".into(), Value::Array(self.turn_outline.clone()));
        map.insert(
            "tokenUsage".into(),
            json!({
                "uncachedInputTokens": self.uncached_input_tokens,
                "outputTokens": self.output_tokens,
                "cacheReadTokens": self.cache_read_tokens,
                "cacheWriteTokens": self.cache_write_tokens,
            }),
        );
        map.insert("contextPressure".into(), context_pressure);
        map.insert(
            "contextBreakdown".into(),
            json!({
                "systemTokens": 0,
                "toolsTokens": 0,
                "messageTokens": self.uncached_input_tokens + self.output_tokens,
            }),
        );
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
        map
    }

    fn summary_projection_values(&self) -> Map<String, Value> {
        let all = self.projection_values();
        let mut out = Map::new();
        for &key in SUMMARY_KEYS {
            if let Some(val) = all.get(key) {
                out.insert(key.to_owned(), val.clone());
            }
        }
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
        let Some(entry) = self.inbox.get(id) else {
            if let Some(succ) = keep_order_slot_for
                && let Some(pos) = self.inbox_order.iter().position(|x| x == id)
            {
                self.inbox_order[pos] = succ.to_owned();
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

    fn apply_control(&mut self, record: &AgentControlRecord) {
        if record.seq() <= self.control_cursor {
            return;
        }
        self.control_cursor = record.seq();
        let time = record.timestamp_ms();
        match record.body() {
            AgentControlRecordBody::WorkingDirectoryChanged { cwd } => {
                self.cwd.clone_from(cwd);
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
                let (wire_id, wire_source, source_kind, rpc_id) =
                    extract_agent_message_source(&self.session_id, message);
                let content = convert_agent_content(&message.content);
                let id = message.message_id.as_str().to_owned();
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
                            self.inbox.get(*oid).is_some_and(|e| {
                                e.target == "next-turn" && e.emitted_splice
                            })
                        })
                        .count();
                    self.inbox_order.push(id.clone());
                    self.inbox.insert(id, promoted);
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
                            self.model_next = wire.clone();
                            self.push_event(
                                "model/selection",
                                time,
                                json!({ "selection": wire }),
                                None,
                                None,
                            );
                        }
                    } else if domain_id == SessionPermission::DOMAIN {
                        if let Ok(Some(perm)) = SessionPermission::from_snapshot(update.snapshot())
                        {
                            let sandbox = serde_json::to_value(perm.sandbox)
                                .unwrap_or_else(|_| json!("workspace-write"));
                            self.permissions_current = sandbox;
                        }
                    } else if domain_id == rsi_agent_goal::GOAL_DOMAIN
                        && let Ok(goal_state) = rsi_agent_goal::GoalState::decode(update.snapshot())
                    {
                        self.goal_current = match goal_state.goal {
                            Some(g) => json!({
                                "id": g.id,
                                "objective": g.objective,
                                "phase": g.phase,
                                "maxRounds": g.max_rounds,
                                "reason": g.reason,
                            }),
                            None => Value::Null,
                        };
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
                let msg = build_claimed_input_message(&self.session_id, fact.seq(), source, content);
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
                let prepared =
                    resolve_step_inputs(&self.session_id, fact.seq(), &self.claimed_inputs, decision);
                if let Some(messages) = prepared
                    && (!messages.is_empty() || self.step > 0)
                {
                    self.close_step_if_open(time);
                    self.step += 1;
                    self.stats_steps += 1;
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
                                if self.title_current.is_null() {
                                    let auto_title = truncate_chars(&preview, 60);
                                    self.title_current = json!(auto_title);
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
            } => {
                match purpose {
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
                }
            }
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
                        self.stats_decode_ms = self
                            .stats_decode_ms
                            .saturating_add(duration_ms.saturating_sub(assembled.ttft_ms.unwrap_or(0)));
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
                    self.pending_compaction =
                        Some((cid, None, Some(cmd_id), start_seq as u64));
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
                                || "Live approval denied the Tool call; it was not executed.".into(),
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
                                ToolContent::Text { text } => json!({ "type": "text", "text": text }),
                                ToolContent::Image { media } => json!({
                                    "type": "image",
                                    "attachment": {
                                        "kind": "image",
                                        "attachmentId": media.id.as_str(),
                                        "mediaType": media.mime,
                                        "byteLength": media.bytes,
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
                    }
                    self.turn_id = None;
                    self.step_id = None;
                    self.active_model = None;
                }
            }
            _ => {}
        }
    }

    fn open_turn_if_needed(&mut self, turn_id: &TurnId, fact_seq: u64, time: u64) {
        if self.turn_id.as_deref() != Some(turn_id.as_str()) {
            self.turn_id = Some(turn_id.as_str().to_owned());
            self.turn += 1;
            self.stats_turns += 1;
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
            let mut src_seqs = vec![start_seq as usize, summary_seq];
            for &s in &shadowed {
                if !src_seqs.contains(&s) {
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

fn convert_agent_content(content: &[AgentMessageContent]) -> Vec<Value> {
    content
        .iter()
        .map(|part| match part {
            AgentMessageContent::Text { text } => json!({ "type": "text", "text": text }),
            AgentMessageContent::File { file } => json!({
                "type": "file",
                "attachment": {
                    "kind": "file",
                    "attachmentId": format!("sha256:{}", file.id().as_str()),
                    "name": file.name(),
                    "byteLength": file.bytes(),
                }
            }),
            AgentMessageContent::Image { media, .. } => json!({
                "type": "image",
                "attachment": {
                    "kind": "image",
                    "attachmentId": media.id.as_str(),
                    "mediaType": media.mime,
                    "byteLength": media.bytes,
                }
            }),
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
    defaults: Option<Arc<dyn AgentSettingsSource>>,
    dispatch: Arc<dyn ApiDispatch>,
    event_hub: Arc<EventHub>,
    workspace_files: Arc<WorkspaceFileRuntime>,
    sessions: RwLock<HashMap<String, Arc<Mutex<ProjectedSession>>>>,
    custom_titles: RwLock<HashMap<String, String>>,
    assistant_streams: RwLock<HashMap<String, Arc<Mutex<LiveAssistantState>>>>,
    follow_tx: broadcast::Sender<(String, Value)>,
    live_watchers: Mutex<HashSet<String>>,
    lifetime: CancellationToken,
}

impl SessionHistoryRuntime {
    #[expect(clippy::too_many_arguments, reason = "Direct injection of host domain contracts")]
    pub fn new(
        ingress: Arc<dyn SessionIngress>,
        store: Arc<dyn SessionStore>,
        projections: Arc<dyn SessionProjections>,
        workspaces: Arc<dyn WorkspaceIngress>,
        defaults: Option<Arc<dyn AgentSettingsSource>>,
        dispatch: Arc<dyn ApiDispatch>,
        event_hub: Arc<EventHub>,
        workspace_files: Arc<WorkspaceFileRuntime>,
        lifetime: CancellationToken,
    ) -> Arc<Self> {
        let (follow_tx, _) = broadcast::channel(2048);
        Arc::new(Self {
            ingress,
            store,
            projections,
            workspaces,
            defaults,
            dispatch,
            event_hub,
            workspace_files,
            sessions: RwLock::new(HashMap::new()),
            custom_titles: RwLock::new(HashMap::new()),
            assistant_streams: RwLock::new(HashMap::new()),
            follow_tx,
            live_watchers: Mutex::new(HashSet::new()),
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

    pub async fn list_sessions(&self, caller: &CallOrigin) -> Result<Value, RemoteError> {
        let service = self.ingress.scoped(caller.clone());
        let page = service
            .list_recent(None, 64)
            .await
            .map_err(|e| RemoteError::internal(e.to_string()))?;
        let ids: Vec<SessionId> = page
            .sessions
            .iter()
            .map(|r| r.header.session_id().clone())
            .collect();
        let running = if ids.is_empty() {
            BTreeSet::new()
        } else {
            self.projections.running_sessions(&ids).unwrap_or_default()
        };
        let mut items = Vec::with_capacity(page.sessions.len() + 4);
        let mut seen_ids = HashSet::with_capacity(page.sessions.len() + 4);

        for row in &page.sessions {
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
                let guard = proj_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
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
                if let Some(hist) = row.header.history_origin() {
                    item["parentSessionId"] = json!(hist.parent_session_id.as_str());
                }
                items.push(item);
            } else {
                // Cold session: ZERO Zstd frame decompressions!
                let custom_title = self
                    .custom_titles
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&sid)
                    .cloned();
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
                        "asOfSeq": if row.durable_fact_seq == 0 { -1 } else { row.durable_fact_seq as i64 },
                        "values": {
                            "modelSelection": { "lastUsed": Value::Null, "next": next_m },
                            "agentPreset": row.header.agent_preset_id().as_str(),
                            "goal": Value::Null,
                            "plan": { "active": false, "pending": false },
                            "title": custom_title,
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
                if let Some(hist) = row.header.history_origin() {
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
        let list = self.list_sessions(caller).await?;
        let mut hits = Vec::new();
        if let Some(items) = list.get("items").and_then(Value::as_array) {
            for item in items {
                let Some(sid) = item.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                if let Ok(proj_arc) = self.ensure_projected(caller, sid, false).await {
                    let guard = proj_arc
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut matched_snippet = None;
                    for &seq in guard.surface_nodes.iter().rev() {
                        if let Some(ev) = guard.events.get(seq) {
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
                                if text.to_lowercase().contains(&needle) {
                                    matched_snippet = Some(truncate_chars(&text, 240));
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(snippet) = matched_snippet {
                        hits.push(json!({
                            "sessionId": sid,
                            "snippet": snippet,
                        }));
                        if hits.len() >= 20 {
                            break;
                        }
                    }
                }
            }
        }
        Ok(json!({
            "items": hits,
            "hasMore": false,
        }))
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
        let proj_arc = self.ensure_projected(caller, session_id, false).await?;
        self.custom_titles
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_owned(), title.to_owned());
        let (seq, changes_frame) = {
            let mut guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.title_current = json!(title);
            let now = now_ms();
            let seq = guard.push_event(
                "session/title",
                now,
                json!({ "title": title, "source": "user" }),
                None,
                None,
            );
            let event_val = guard.events[seq].clone();
            let _ = self
                .event_hub
                .session_event_tx
                .send((session_id.to_owned(), event_val));
            let frame = json!({
                "type": "projection",
                "sessionId": session_id,
                "seq": seq,
                "changes": [{ "key": "title", "val": title }],
            });
            (seq, frame)
        };
        let _ = self
            .event_hub
            .projection_tx
            .send((session_id.to_owned(), changes_frame));
        Ok(json!({ "title": title, "seq": seq }))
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
        let (header, durable_fact_seq, durable_control_seq, handle_opt) =
            match service.read_summary(&sid).await {
                Ok(summary) => (
                    summary.header,
                    summary.durable_fact_seq,
                    summary.durable_control_seq,
                    None,
                ),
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
                    (hdr, 0, 0, Some(handle))
                }
                Err(e) => return Err(RemoteError::internal(e.to_string())),
            };

        let proj_arc = {
            let mut map = self
                .sessions
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(session_id.to_owned())
                .or_insert_with(|| {
                    let mut p = ProjectedSession::new(header.clone());
                    if let Some(custom) = self
                        .custom_titles
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(session_id)
                    {
                        p.title_current = json!(custom);
                    }
                    Arc::new(Mutex::new(p))
                })
                .clone()
        };

        let already_watching = self
            .live_watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(session_id);
        if !already_watching {
            self.catch_up_store(&sid, &proj_arc, durable_fact_seq, durable_control_seq)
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

    async fn catch_up_store(
        &self,
        sid: &SessionId,
        proj_arc: &Arc<Mutex<ProjectedSession>>,
        target_fact_seq: u64,
        target_control_seq: u64,
    ) -> Result<(), RemoteError> {
        let (mut cur_fact, mut cur_ctrl) = {
            let guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (guard.fact_cursor, guard.control_cursor)
        };

        while cur_ctrl < target_control_seq {
            let limit = (target_control_seq - cur_ctrl).min(64) as usize;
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
                break;
            }
            let mut guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for rec in &page.records {
                cur_ctrl = rec.seq();
                guard.apply_control(rec);
            }
        }

        while cur_fact < target_fact_seq {
            let limit = (target_fact_seq - cur_fact).min(256) as usize;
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
                break;
            }
            let mut guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for fact in &page.facts {
                cur_fact = fact.seq();
                guard.apply_fact(fact);
            }
        }
        Ok(())
    }

    fn assistant_state_for(&self, session_id: &str) -> Arc<Mutex<LiveAssistantState>> {
        let mut map = self
            .assistant_streams
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(session_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(LiveAssistantState::default())))
            .clone()
    }

    fn ensure_live_watcher(
        self: &Arc<Self>,
        sid: SessionId,
        handle: Arc<dyn SessionHandle>,
        proj_arc: Arc<Mutex<ProjectedSession>>,
    ) {
        let sid_str = sid.as_str().to_owned();
        {
            let mut watchers = self
                .live_watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !watchers.insert(sid_str.clone()) {
                return;
            }
        }

        let rt = self.clone();
        let stop = self.lifetime.child_token();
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
            let model_rt = rt.clone();
            let model_sid = sid_str.clone();
            let model_stop = stop.clone();
            let model_task = tokio::spawn(async move {
                let Ok(mut model_stream) = model_handle.observe_models().await else {
                    return;
                };
                let assistant_state = model_rt.assistant_state_for(&model_sid);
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
                        let mut ready = false;
                        for _ in 0..16 {
                            let (is_ready, is_settled) = {
                                let st = assistant_state
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                let r = st
                                    .active
                                    .as_ref()
                                    .is_some_and(|a| a.attempt_id == snap.effect_id.as_str())
                                    || st
                                        .pending_start
                                        .as_ref()
                                        .is_some_and(|p| p.attempt_id == snap.effect_id.as_str());
                                let s = st.last_settled_attempt.as_deref()
                                    == Some(snap.effect_id.as_str());
                                (r, s)
                            };
                            ready = is_ready;
                            if is_ready || is_settled {
                                break;
                            }
                            tokio::task::yield_now().await;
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
                        let mut st = assistant_state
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
                                let _ = model_rt.follow_tx.send((
                                    model_sid.clone(),
                                    json!({ "type": "assistant-stream", "frame": start_frame }),
                                ));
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
                                let _ = model_rt.follow_tx.send((
                                    model_sid.clone(),
                                    json!({ "type": "assistant-stream", "frame": chunk_frame }),
                                ));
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
                }
            });

            let _ = tokio::join!(obs_task, model_task, inter_task);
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
        let mut state_relevant = false;

        let (
            new_events,
            proj_frame,
            cwd_changed,
            was_in_turn,
            now_in_turn,
            user_msg_time,
        ) = {
            let mut guard = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.published_proj.is_empty() {
                let init_seq = guard.cursor();
                for (k, v) in guard.projection_values() {
                    guard.published_proj.insert(k, (init_seq, v));
                }
            }
            let before_len = guard.events.len();
            let before_cwd = guard.cwd.clone();
            let before_inbox_len = guard.inbox.len();
            let was_in_turn = guard.turn_id.is_some();

            for observation in batch {
                let prev_in_turn = guard.turn_id.is_some();
                match observation {
                    SessionObservation::Control { record, .. } => {
                        if matches!(
                            record.body(),
                            AgentControlRecordBody::ActivationSettled { .. }
                                | AgentControlRecordBody::ActivationStarted { .. }
                                | AgentControlRecordBody::WaitParked { .. }
                                | AgentControlRecordBody::WaitResumed { .. }
                        ) {
                            state_relevant = true;
                        }
                        guard.apply_control(&record);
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
            let after_cursor = guard.cursor();
            let mut changes = Vec::new();
            if after_cursor >= 0 {
                let after_proj = guard.projection_values();
                for (k, v) in after_proj {
                    let should_emit = match guard.published_proj.get(&k) {
                        None => true,
                        Some((prev_seq, prev_val)) => prev_val != &v && after_cursor > *prev_seq,
                    };
                    if should_emit {
                        guard.published_proj.insert(k.clone(), (after_cursor, v.clone()));
                        changes.push(json!({ "key": k, "val": v }));
                    }
                }
            }
            let proj_frame = (!changes.is_empty()).then(|| {
                json!({
                    "type": "projection",
                    "sessionId": session_id,
                    "seq": after_cursor,
                    "changes": changes,
                })
            });
            let cwd_changed = (guard.cwd != before_cwd).then(|| PathBuf::from(&guard.cwd));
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
                cwd_changed,
                was_in_turn,
                now_in_turn,
                user_msg_time,
            )
        };

        if let Some(old_cwd) = cwd_changed {
            self.workspace_files.invalidate_cwd(&old_cwd);
        }
        {
            let ast_arc = self.assistant_state_for(session_id);
            let mut st = ast_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(last_eff) = settled_conv_effects.last() {
                st.pending_start = None;
                st.last_settled_attempt = Some(last_eff.clone());
            } else if saw_turn_end && started_conv_effect.is_none() {
                st.pending_start = None;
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
                let _ = self
                    .follow_tx
                    .send((session_id.to_owned(), json!({ "type": "event", "event": ev })));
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
                    let _ = self.follow_tx.send((
                        session_id.to_owned(),
                        json!({ "type": "assistant-stream", "frame": end_frame }),
                    ));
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
                let _ = self.follow_tx.send((
                    session_id.to_owned(),
                    json!({ "type": "assistant-stream", "frame": abandoned_frame }),
                ));
            }
            if let Some((eff, started_after_seq, turn, step)) = started_conv_effect {
                st.pending_start = Some(PendingAssistantStart {
                    attempt_id: eff,
                    started_after_seq,
                    turn,
                    step,
                });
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
        let sid = SessionId::new(session_id).map_err(|_| RemoteError::bad_request("invalid sessionId"))?;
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
        let timeout_ms = request
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(30_000);
        let after_seq = request
            .get("afterSeq")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        let max_messages = request
            .get("maxMessages")
            .and_then(Value::as_u64)
            .unwrap_or(50) as usize;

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

            let proj_arc = rt.ensure_projected(&caller, &session_id, true).await?;
            let (opening, opening_cursor, opening_rev, mut follow_rx) = build_follow_opening(
                &rt,
                &proj_arc,
                &session_id,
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
                    Ok((sid, item)) if sid == session_id => {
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
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let missed = collect_lagged_events(&proj_arc, next_seq);
                        for ev in missed {
                            if let Some(seq) = ev.get("seq").and_then(Value::as_i64) {
                                next_seq = seq + 1;
                            }
                            yield Ok(json!({ "type": "event", "event": ev }));
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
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
                .resolve_session_cwd(caller, cur)
                .await
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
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
        match self.load_workspace_review_files(caller, &sid, &turn_id, &cwd).await {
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
                _ => return plain_response(StatusCode::NOT_FOUND, "Change comparison unavailable."),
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
        method: &Method,
        path: &str,
        query: Option<&str>,
    ) -> Response<ApplicationBody> {
        let Some((sid, seq, index)) = parse_session_seq_index_query(query) else {
            return plain_response(StatusCode::BAD_REQUEST, "Invalid file coordinates.");
        };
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
                    .filter(|ev| ev.get("type").and_then(Value::as_str) == Some("deliverables/presented"))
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
        let body = if method == Method::HEAD {
            application_body_empty()
        } else {
            application_body_bytes(Bytes::from(md.clone()))
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/markdown; charset=utf-8")
            .header(header::CONTENT_LENGTH, md.len().to_string())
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
        let jsonl = {
            let g = proj_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut hdr = g.dsh_header();
            if let Some(obj) = hdr.as_object_mut() {
                obj.insert("type".into(), json!("session"));
            }
            let mut buf = serde_json::to_string(&hdr).unwrap_or_default();
            buf.push('\n');
            for ev in &g.events {
                if let Ok(line) = serde_json::to_string(ev) {
                    buf.push_str(&line);
                    buf.push('\n');
                }
            }
            buf.into_bytes()
        };
        let zip_bytes = build_single_file_zip("session.v4.jsonl", &jsonl);
        let safe_sid: String = sid
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let body = if method == Method::HEAD {
            application_body_empty()
        } else {
            application_body_bytes(Bytes::from(zip_bytes.clone()))
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"session-{safe_sid}.zip\""),
            )
            .header(header::CONTENT_LENGTH, zip_bytes.len().to_string())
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
            .workspaces
            .local_coordinates(caller.clone(), Path::new(cwd))
            .await
            .ok()?;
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
        Some((scope, interval_id, all_files))
    }

    pub fn read_attachment_base64(&self, request: &Value) -> Result<Value, RemoteError> {
        self.workspace_files.read_attachment_base64(request)
    }
}

fn build_follow_opening(
    rt: &SessionHistoryRuntime,
    proj_arc: &Mutex<ProjectedSession>,
    session_id: &str,
    before_seq: Option<u64>,
    max_messages: usize,
    through_seq: Option<i64>,
    turn_window: Option<&Value>,
    want_assistant: bool,
) -> Result<(Value, i64, u64, broadcast::Receiver<(String, Value)>), RemoteError> {
    let guard = proj_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ast_arc = rt.assistant_state_for(session_id);
    let ast = ast_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let follow_rx = rt.follow_tx.subscribe();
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

fn collect_lagged_events(proj_arc: &Mutex<ProjectedSession>, next_seq: i64) -> Vec<Value> {
    let guard = proj_arc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let start = next_seq.max(0) as usize;
    if start < guard.events.len() {
        guard.events[start..].to_vec()
    } else {
        Vec::new()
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

fn spawn_approval_waterfall(
    hub: Arc<EventHub>,
    handle: Arc<dyn SessionHandle>,
    session_id: String,
    approval: ApprovalRequest,
    stop: CancellationToken,
) {
    tokio::spawn(async move {
        let payload = json!({
            "requestId": approval.id,
            "sessionId": session_id,
            "ownerSessionId": approval.subject.session_id(),
            "turnId": approval.subject.turn_id(),
            "callId": approval.subject.effect_id(),
            "toolName": approval.action,
            "action": approval.action,
            "reason": approval.reason,
        });
        let Some(reply) = hub
            .ask_waterfall(&session_id, "approval/request", payload, stop)
            .await
        else {
            return;
        };
        let approved = reply
            .get("approved")
            .and_then(Value::as_bool)
            .or_else(|| {
                reply
                    .get("decision")
                    .and_then(Value::as_str)
                    .map(|d| d == "allow" || d == "allow-once" || d == "approved")
            })
            .unwrap_or(false);
        let decision = if approved {
            ApprovalDecision::AllowOnce
        } else {
            ApprovalDecision::Deny
        };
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
        let payload = serde_json::to_value(&question).unwrap_or_else(|_| json!({}));
        let Some(reply) = hub
            .ask_waterfall(&session_id, "user-questions/request", payload, stop)
            .await
        else {
            return;
        };
        if let Ok(answer) = serde_json::from_value::<QuestionAnswer>(reply) {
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
    let crc = crc32_ieee(data);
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

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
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
    fn inbox_splice_events_advance_cursor_and_estimate_compacted_tokens() {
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
        assert_eq!(
            projected.projection_values()["inbox"],
            json!({ "next-turn": [], "next-step": [] })
        );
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

        // Simulate active turn so follow-up queue emits durable splice events.
        projected.turn_id = Some("turn-active".into());
        let mid = MessageId::new("msg-q-1").unwrap();
        let accepted = AgentControlRecord::new(
            3,
            1_700_000_000_010,
            AgentControlRecordBody::MessageAccepted {
                message: AgentMessage {
                    message_id: mid.clone(),
                    source: AgentMessageSource::Human { attribution: None },
                    content: vec![AgentMessageContent::Text {
                        text: "QUESTION_003 Retain this recent exchange.".into(),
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
        projected.apply_control(&accepted);
        assert_eq!(projected.cursor(), 0);
        assert_eq!(projected.events[0]["type"], "agent/inbox/spliced");
        assert_eq!(
            projected.projection_values()["inbox"]["next-turn"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let claimed = AgentControlRecord::new(
            4,
            1_700_000_000_020,
            AgentControlRecordBody::MessageClaimed {
                message_id: mid,
                activation_id: ActivationId::new("act-1").unwrap(),
                turn_id: TurnId::new("turn-1").unwrap(),
                step_id: StepId::new("step-1").unwrap(),
                claimed_fact_seq: 1,
            },
        )
        .unwrap();
        projected.apply_control(&claimed);
        assert_eq!(projected.cursor(), 1);
        assert_eq!(projected.events[1]["type"], "agent/inbox/spliced");
        assert_eq!(projected.events[1]["data"]["removedCount"], 1);
        assert_eq!(
            projected.projection_values()["inbox"],
            json!({ "next-turn": [], "next-step": [] })
        );

        let user_ev = json!({
            "type": "user/message",
            "data": { "content": [{ "type": "text", "text": "abcd1234" }] }
        });
        let assistant_ev = json!({
            "type": "assistant/message",
            "data": {
                "message": {
                    "content": [
                        { "type": "text", "text": "hello" },
                        { "type": "tool-call", "arguments": "{\"k\":1}" }
                    ]
                }
            }
        });
        assert_eq!(estimate_event_text_bytes(&user_ev), 8);
        assert_eq!(estimate_event_text_bytes(&assistant_ev), 12);
    }

    #[test]
    fn projection_values_match_dsh_023_alpha3_session_projection_map() {
        let header = SessionHeader::new_local(
            SessionId::new("session-proj-test").unwrap(),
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
        let projected = ProjectedSession::new(header);
        let values = projected.projection_values();
        assert_eq!(
            values.get("inbox"),
            Some(&json!({ "next-turn": [], "next-step": [] }))
        );
        assert_eq!(
            values.get("permissions"),
            Some(&json!({ "currentValue": "workspace-write" }))
        );
        assert_eq!(
            values.get("contextPressure"),
            Some(&json!({ "contextWindow": 128_000 }))
        );
    }

    #[test]
    fn session_reference_candidate_matches_dsh_mention_contract() {
        let row = format_session_reference_candidate(
            "session-abc",
            "Build [v2]\\plan",
            Some("/ws/a"),
            Some("/ws/a"),
            1_700_000_000_123,
        );
        assert_eq!(row["sessionId"], "session-abc");
        assert_eq!(row["label"], "Build [v2]\\plan");
        assert_eq!(row["displayTitle"], "Build [v2]\\plan");
        assert_eq!(row["cwd"], "/ws/a");
        assert_eq!(row["sameWorkspace"], true);
        assert_eq!(row["createdAt"], 1_700_000_000_123_u64);
        assert_eq!(
            row["mention"],
            "@[Build [v2\\]\\\\plan](dsh-session:InNlc3Npb24tYWJjIg)"
        );

        let untitled = format_session_reference_candidate("session-xyz", "", None, Some("/ws/a"), 42);
        assert_eq!(untitled["label"], "session-xyz");
        assert_eq!(untitled["sameWorkspace"], false);
        assert!(untitled.get("cwd").is_none());
    }

    #[test]
    fn tool_call_blocks_preserve_raw_json_string_arguments_for_dsh_partial_arguments() {
        let mut conv = StreamChunkConverter::new(1_000);
        conv.accept(
            5,
            &LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::ToolCall {
                    id: "call-1".into(),
                    name: "file_read".into(),
                    kind: rsi_ai_protocol::ToolCallKind::Function,
                },
            },
        );
        conv.accept(
            10,
            &LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::ToolArguments(r#"{"path":"delivered.txt"}"#.into()),
            },
        );
        conv.accept(12, &LanguageEvent::ContentFinished { index: 0 });
        let assembled = conv.into_assembled();
        assert_eq!(
            assembled.blocks,
            vec![json!({
                "type": "tool-call",
                "id": "call-1",
                "name": "file_read",
                "arguments": r#"{"path":"delivered.txt"}"#,
            })]
        );
        assert_eq!(
            assembled.tool_calls,
            vec![(
                "call-1".into(),
                "file_read".into(),
                r#"{"path":"delivered.txt"}"#.into(),
            )]
        );
    }

    #[test]
    fn observation_flush_boundary_coalesces_turn_edges_without_delaying_active_queue() {
        let sid = SessionId::new("session-batch-test").unwrap();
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
        let proj = Arc::new(Mutex::new(ProjectedSession::new(header)));

        let accepted_body = AgentControlRecordBody::MessageAccepted {
            message: AgentMessage {
                message_id: MessageId::new("msg-b1").unwrap(),
                source: AgentMessageSource::Human { attribution: None },
                content: vec![AgentMessageContent::Text { text: "hi".into() }],
                options: MessageOptions::default(),
            },
            delivery: MessageDelivery::NextTurn,
            bound_turn_id: None,
            root_session_id: sid.clone(),
            target: MessageTarget::NextTurn,
            wake_required: true,
        };
        assert!(!is_control_flush_boundary(&accepted_body, &proj, true));

        let model_started_body = SessionFactBody::ModelStarted {
            turn_id: TurnId::new("turn-1").unwrap(),
            effect_id: EffectId::new("eff-1").unwrap(),
        };
        assert!(is_fact_flush_boundary(&model_started_body));

        proj.lock().unwrap().turn_id = Some("turn-1".into());
        assert!(is_control_flush_boundary(&accepted_body, &proj, true));

        let terminal_body = SessionFactBody::CancelRequested {
            turn_id: TurnId::new("turn-1").unwrap(),
            reason: None,
        };
        assert!(!is_fact_flush_boundary(&terminal_body));

        let boundary_body = AgentControlRecordBody::TurnBoundaryRecorded {
            turn_id: TurnId::new("turn-1").unwrap(),
            terminal_fact_seq: 3,
        };
        assert!(is_control_flush_boundary(&boundary_body, &proj, false));
    }
}
