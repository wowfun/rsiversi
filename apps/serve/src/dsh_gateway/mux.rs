//! Typert `/api/remote.mux` WebSocket multiplexer, `$events` notifications/waterfalls, and live pub/sub channels.

use async_stream::stream;
use futures_util::{SinkExt as _, Stream, StreamExt as _};
use rsi_api_http::ApplicationWebSocket;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::{
    Message,
    protocol::{CloseFrame, frame::coding::CloseCode},
};
use tokio_util::sync::CancellationToken;

pub(crate) type BoxJsonStream = Pin<Box<dyn Stream<Item = Result<Value, RemoteError>> + Send>>;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RemoteError {
    pub code: String,
    pub message: String,
    pub details: Value,
}

impl RemoteError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new("gateway/bad-request", message, json!({}))
    }

    pub fn arguments_invalid(endpoint: &str, message: impl Into<String>) -> Self {
        Self::new(
            "gateway/arguments-invalid",
            format!("typert gateway: {endpoint}: {}", message.into()),
            json!({ "endpoint": endpoint }),
        )
    }

    pub fn unavailable(endpoint: &str, message: impl Into<String>) -> Self {
        Self::new(
            "gateway/invocation-unavailable",
            format!("typert gateway: {endpoint}: {}", message.into()),
            json!({ "endpoint": endpoint }),
        )
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("gateway/internal", message, json!({}))
    }

    pub fn cancelled(endpoint: &str) -> Self {
        Self::new(
            "gateway/cancelled",
            format!("Remote invocation \"{endpoint}\" was aborted"),
            json!({}),
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) enum WaterfallOutcome {
    Result(Option<Value>),
    Next,
    Rejected,
}

struct PendingWaterfall {
    id: String,
    agent_id: String,
    event: String,
    frame: Value,
    delivered_to: HashSet<String>,
    responder: Option<oneshot::Sender<WaterfallOutcome>>,
}

const MAX_EVENT_CLIENT_QUEUE: usize = 256;
const MAX_ACTIVE_STREAMS_PER_SOCKET: usize = 128;
const MAX_STREAM_UPLINK_ITEMS: usize = 256;

struct ConnectedEventClient {
    tx: mpsc::Sender<Value>,
    lagged: CancellationToken,
}

fn evict_client_locked(guard: &mut EventHubInner, client_id: &str) {
    if let Some(removed) = guard.clients.remove(client_id) {
        removed.lagged.cancel();
    }
    let mut ready_next = Vec::new();
    for (id, wf) in &mut guard.waterfalls {
        if wf.delivered_to.remove(client_id) && wf.delivered_to.is_empty() {
            ready_next.push(id.clone());
        }
    }
    for id in ready_next {
        if let Some(mut wf) = guard.waterfalls.remove(&id)
            && let Some(responder) = wf.responder.take()
        {
            let _ = responder.send(WaterfallOutcome::Next);
        }
    }
}

#[derive(Debug)]
pub(crate) struct EventHub {
    host_home: String,
    inner: Mutex<EventHubInner>,
    pub projection_tx: broadcast::Sender<(String, Value)>,
    pub session_event_tx: broadcast::Sender<(String, Value)>,
    pub session_state_tx: broadcast::Sender<String>,
    pub session_status_tx: broadcast::Sender<Value>,
    pub workspace_wake_tx: watch::Sender<u64>,
    workspace_seq: AtomicU64,
    session_read_states: Mutex<HashMap<String, Value>>,
}

struct EventHubInner {
    clients: HashMap<String, ConnectedEventClient>,
    waterfalls: HashMap<String, PendingWaterfall>,
}

impl std::fmt::Debug for EventHubInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventHubInner")
            .field("clients", &self.clients.len())
            .field("waterfalls", &self.waterfalls.len())
            .finish()
    }
}

impl EventHub {
    pub fn new(host_home: String) -> Arc<Self> {
        let (projection_tx, _) = broadcast::channel(256);
        let (session_event_tx, _) = broadcast::channel(512);
        let (session_state_tx, _) = broadcast::channel(256);
        let (session_status_tx, _) = broadcast::channel(128);
        let (workspace_wake_tx, _) = watch::channel(0);
        Arc::new(Self {
            host_home,
            inner: Mutex::new(EventHubInner {
                clients: HashMap::new(),
                waterfalls: HashMap::new(),
            }),
            projection_tx,
            session_event_tx,
            session_state_tx,
            session_status_tx,
            workspace_wake_tx,
            workspace_seq: AtomicU64::new(0),
            session_read_states: Mutex::new(HashMap::new()),
        })
    }

    pub fn notify_workspace_changed(&self) {
        let next = self.workspace_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.workspace_wake_tx.send_replace(next);
    }

    pub fn emit_remote_event(&self, event: &str, args: Vec<Value>) {
        let wire = json!({
            "type": "emit",
            "event": event,
            "args": args,
        });
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut lagged_ids = Vec::new();
        for (cid, client) in &guard.clients {
            if client.tx.try_send(wire.clone()).is_err() {
                lagged_ids.push(cid.clone());
            }
        }
        for cid in lagged_ids {
            evict_client_locked(&mut guard, &cid);
        }
    }

    pub fn pending_events_for_session(&self, session_id: &str) -> Vec<&'static str> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut kinds = Vec::new();
        for wf in guard.waterfalls.values() {
            if wf.agent_id == session_id {
                let tag = match wf.event.as_str() {
                    "approval/request" => "approval",
                    "user-questions/request" => "question",
                    _ => "other",
                };
                if !kinds.contains(&tag) {
                    kinds.push(tag);
                }
            }
        }
        kinds
    }

    pub async fn ask_waterfall(
        self: &Arc<Self>,
        agent_id: &str,
        event: &str,
        request: Value,
        stop: CancellationToken,
    ) -> Option<Value> {
        let event_id = random_uuid_v4();
        let (tx, rx) = oneshot::channel();
        let frame = json!({
            "type": "waterfall",
            "event": event,
            "eventId": event_id,
            "agentId": agent_id,
            "request": request,
        });
        {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut delivered_to = HashSet::new();
            let mut lagged_ids = Vec::new();
            for (cid, client) in &guard.clients {
                if client.tx.try_send(frame.clone()).is_ok() {
                    delivered_to.insert(cid.clone());
                } else {
                    lagged_ids.push(cid.clone());
                }
            }
            for cid in lagged_ids {
                evict_client_locked(&mut guard, &cid);
            }
            guard.waterfalls.insert(
                event_id.clone(),
                PendingWaterfall {
                    id: event_id.clone(),
                    agent_id: agent_id.to_owned(),
                    event: event.to_owned(),
                    frame,
                    delivered_to,
                    responder: Some(tx),
                },
            );
        }
        let _ = self.session_state_tx.send(agent_id.to_owned());

        let result = tokio::select! {
            biased;
            () = stop.cancelled() => {
                self.cancel_waterfall(&event_id);
                None
            }
            res = rx => match res {
                Ok(WaterfallOutcome::Result(val)) => val,
                Ok(WaterfallOutcome::Next | WaterfallOutcome::Rejected) | Err(_) => None,
            }
        };
        let _ = self.session_state_tx.send(agent_id.to_owned());
        result
    }

    pub fn cancel_waterfall(&self, event_id: &str) {
        let removed = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.waterfalls.remove(event_id).map(|wf| {
                let cancel_frame = json!({
                    "type": "cancel",
                    "eventId": wf.id,
                });
                for cid in &wf.delivered_to {
                    if let Some(c) = guard.clients.get(cid) {
                        let _ = c.tx.send(cancel_frame.clone());
                    }
                }
                wf.agent_id
            })
        };
        if let Some(agent_id) = removed {
            let _ = self.session_state_tx.send(agent_id);
        }
    }

    pub fn settle_event_result(&self, payload: &Value) -> Result<Value, RemoteError> {
        let Some(args) = payload.get("args").and_then(Value::as_object) else {
            return Err(RemoteError::bad_request(
                "Remote event result requires an args object",
            ));
        };
        let Some(client_id) = args
            .get("clientId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err(RemoteError::bad_request("invalid clientId"));
        };
        let Some(event_id) = args
            .get("eventId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err(RemoteError::bad_request("invalid eventId"));
        };
        let Some(outcome_obj) = args.get("outcome").and_then(Value::as_object) else {
            return Err(RemoteError::bad_request("invalid outcome"));
        };
        let kind = outcome_obj
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();

        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.clients.contains_key(client_id) {
            return Err(RemoteError::internal(
                "Remote event result identifies no active event stream",
            ));
        }
        let Some(wf) = guard.waterfalls.get_mut(event_id) else {
            return Ok(Value::Null);
        };
        if !wf.delivered_to.remove(client_id) {
            return Ok(Value::Null);
        }
        let settle = match kind {
            "result" => Some(WaterfallOutcome::Result(outcome_obj.get("value").cloned())),
            "rejected" => Some(WaterfallOutcome::Rejected),
            "next" => wf.delivered_to.is_empty().then_some(WaterfallOutcome::Next),
            _ => return Err(RemoteError::bad_request("unknown outcome kind")),
        };
        if let Some(outcome) = settle
            && let Some(mut finished) = guard.waterfalls.remove(event_id)
        {
            let cancel_frame = json!({
                "type": "cancel",
                "eventId": finished.id,
            });
            for other_cid in &finished.delivered_to {
                if let Some(c) = guard.clients.get(other_cid) {
                    let _ = c.tx.send(cancel_frame.clone());
                }
            }
            if let Some(responder) = finished.responder.take() {
                let _ = responder.send(outcome);
            }
        }
        Ok(Value::Null)
    }

    pub fn open_events_stream(self: &Arc<Self>, payload: &Value) -> Result<BoxJsonStream, RemoteError> {
        let valid_empty = payload
            .as_object()
            .is_some_and(|o| {
                o.len() == 1
                    && o.get("args")
                        .and_then(Value::as_object)
                        .is_some_and(serde_json::Map::is_empty)
            });
        if !valid_empty {
            return Err(RemoteError::arguments_invalid(
                "$events",
                "forwarded Remote event stream requires an empty args object",
            ));
        }
        let client_id = random_uuid_v4();
        let (tx, mut rx) = mpsc::channel(MAX_EVENT_CLIENT_QUEUE);
        let lagged = CancellationToken::new();
        {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut overflowed = false;
            for wf in guard.waterfalls.values_mut() {
                if tx.try_send(wf.frame.clone()).is_ok() {
                    wf.delivered_to.insert(client_id.clone());
                } else {
                    overflowed = true;
                    break;
                }
            }
            if overflowed {
                lagged.cancel();
            } else {
                guard.clients.insert(
                    client_id.clone(),
                    ConnectedEventClient {
                        tx,
                        lagged: lagged.clone(),
                    },
                );
            }
            if overflowed {
                evict_client_locked(&mut guard, &client_id);
            }
        }

        let hub = Arc::clone(self);
        let ready_frame = json!({
            "type": "ready",
            "clientId": client_id,
            "host": { "home": self.host_home },
        });
        struct ClientDropGuard {
            hub: Arc<EventHub>,
            client_id: String,
        }
        impl Drop for ClientDropGuard {
            fn drop(&mut self) {
                let mut guard = self
                    .hub
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                evict_client_locked(&mut guard, &self.client_id);
            }
        }
        let drop_guard = ClientDropGuard { hub, client_id };

        Ok(Box::pin(stream! {
            let _guard = drop_guard;
            yield Ok(ready_frame);
            loop {
                let next = tokio::select! {
                    biased;
                    () = lagged.cancelled() => None,
                    item = rx.recv() => item,
                };
                let Some(frame) = next else {
                    break;
                };
                yield Ok(frame);
            }
        }))
    }

    pub fn session_status_baseline(&self) -> Vec<Value> {
        self.session_read_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    pub fn mark_session_status(&self, session_id: &str, action: &Value) -> Value {
        let now = now_ms();
        let unread = action
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k == "unread");
        let state = json!({
            "sessionId": session_id,
            "unread": unread,
            "updatedAt": now,
        });
        self.session_read_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_owned(), state.clone());
        let _ = self.session_status_tx.send(json!({
            "type": "upsert",
            "state": state,
        }));
        json!({ "accepted": true })
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ClientMuxFrame {
    Open {
        #[serde(rename = "streamId")]
        stream_id: String,
        endpoint: String,
        payload: Value,
    },
    Item {
        #[serde(rename = "streamId")]
        stream_id: String,
        #[serde(default)]
        value: Value,
    },
    End {
        #[serde(rename = "streamId")]
        stream_id: String,
    },
    Cancel {
        #[serde(rename = "streamId")]
        stream_id: String,
    },
}

struct ActiveStreamControl {
    cancel: CancellationToken,
    uplink_tx: Option<mpsc::Sender<Value>>,
    ended: bool,
}

pub(crate) trait StreamOpener: Send + Sync + 'static {
    fn open_stream(
        &self,
        endpoint: &str,
        payload: Value,
        uplink: mpsc::Receiver<Value>,
        stop: CancellationToken,
        caller: &super::GatewayCaller,
    ) -> Result<BoxJsonStream, RemoteError>;
}

pub(crate) async fn serve_remote_mux(
    mut socket: ApplicationWebSocket,
    opener: Arc<dyn StreamOpener>,
    caller: super::GatewayCaller,
    retired: CancellationToken,
) {
    let socket_stop = CancellationToken::new();
    let _socket_drop_guard = socket_stop.clone().drop_guard();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(256);
    let streams: Arc<Mutex<HashMap<String, ActiveStreamControl>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut heartbeat = tokio::time::interval(Duration::from_secs(2));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume immediate initial tick.
    heartbeat.tick().await;
    let mut missed_pongs = 0u8;

    loop {
        tokio::select! {
            biased;
            () = retired.cancelled() => {
                let _ = socket.send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Away,
                    reason: "peer left".into(),
                }))).await;
                break;
            }
            () = caller.actual_device.revoked.cancelled() => {
                let _ = socket.send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Policy,
                    reason: "device revoked".into(),
                }))).await;
                break;
            }
            Some(outbound) = out_rx.recv() => {
                if socket.feed(outbound).await.is_err() {
                    break;
                }
                let mut feed_failed = false;
                for _ in 0..63 {
                    let Ok(more) = out_rx.try_recv() else {
                        break;
                    };
                    if socket.feed(more).await.is_err() {
                        feed_failed = true;
                        break;
                    }
                }
                if feed_failed || socket.flush().await.is_err() {
                    break;
                }
            }
            incoming = socket.next() => {
                let Some(Ok(frame)) = incoming else {
                    break;
                };
                missed_pongs = 0;
                match frame {
                    Message::Text(text) => {
                        let Ok(parsed) = serde_json::from_str::<ClientMuxFrame>(&text) else {
                            let _ = socket.send(Message::Close(Some(CloseFrame {
                                code: CloseCode::Policy,
                                reason: "invalid Remote stream request".into(),
                            }))).await;
                            break;
                        };
                        if !handle_mux_frame(
                            parsed,
                            &streams,
                            &opener,
                            &out_tx,
                            &caller,
                            &socket_stop,
                        ).await {
                            let _ = socket.send(Message::Close(Some(CloseFrame {
                                code: CloseCode::Policy,
                                reason: "duplicate Remote stream id".into(),
                            }))).await;
                            break;
                        }
                    }
                    Message::Binary(_) => {
                        let _ = socket.send(Message::Close(Some(CloseFrame {
                            code: CloseCode::Unsupported,
                            reason: "text messages required".into(),
                        }))).await;
                        break;
                    }
                    Message::Ping(payload) => {
                        let _ = socket.send(Message::Pong(payload)).await;
                    }
                    Message::Pong(_) => {}
                    Message::Close(_) => break,
                    Message::Frame(_) => {}
                }
            }
            _ = heartbeat.tick() => {
                if missed_pongs >= 2 {
                    break;
                }
                missed_pongs += 1;
                if socket.send(Message::Ping(Bytes::new())).await.is_err() {
                    break;
                }
            }
        }
    }

    let remaining: Vec<ActiveStreamControl> = streams
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain()
        .map(|(_, v)| v)
        .collect();
    for ctrl in remaining {
        ctrl.cancel.cancel();
    }
}

use bytes::Bytes;

async fn handle_mux_frame(
    frame: ClientMuxFrame,
    streams: &Arc<Mutex<HashMap<String, ActiveStreamControl>>>,
    opener: &Arc<dyn StreamOpener>,
    out_tx: &mpsc::Sender<Message>,
    caller: &super::GatewayCaller,
    socket_stop: &CancellationToken,
) -> bool {
    match frame {
        ClientMuxFrame::Open {
            stream_id,
            endpoint,
            payload,
        } => {
            if stream_id.is_empty()
                || stream_id.len() > 256
                || endpoint.is_empty()
                || endpoint.len() > 256
            {
                return false;
            }
            let cancel = socket_stop.child_token();
            let (uplink_tx, uplink_rx) = mpsc::channel(MAX_STREAM_UPLINK_ITEMS);
            let over_capacity = {
                let mut guard = streams
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.contains_key(&stream_id) {
                    return false;
                }
                if guard.len() >= MAX_ACTIVE_STREAMS_PER_SOCKET {
                    true
                } else {
                    guard.insert(
                        stream_id.clone(),
                        ActiveStreamControl {
                            cancel: cancel.clone(),
                            uplink_tx: Some(uplink_tx),
                            ended: false,
                        },
                    );
                    false
                }
            };
            if over_capacity {
                let _ = send_mux_json(
                    out_tx,
                    &json!({
                        "type": "error",
                        "streamId": stream_id,
                        "error": RemoteError::new("gateway/capacity", "Too many concurrent streams on connection", Value::Null),
                    }),
                )
                .await;
                return true;
            }
            let opener = Arc::clone(opener);
            let streams = Arc::clone(streams);
            let out_tx = out_tx.clone();
            let caller = caller.clone();
            tokio::spawn(async move {
                let stream_res = opener.open_stream(&endpoint, payload, uplink_rx, cancel.clone(), &caller);
                match stream_res {
                    Err(err) => {
                        let _ = send_mux_json(
                            &out_tx,
                            &json!({
                                "type": "error",
                                "streamId": stream_id,
                                "error": err,
                            }),
                        )
                        .await;
                    }
                    Ok(mut source) => {
                        let mut failed: Option<RemoteError> = None;
                        loop {
                            let next = tokio::select! {
                                biased;
                                () = cancel.cancelled() => break,
                                item = source.next() => item,
                            };
                            match next {
                                Some(Ok(value)) => {
                                    if send_mux_json(
                                        &out_tx,
                                        &json!({
                                            "type": "item",
                                            "streamId": stream_id,
                                            "value": value,
                                        }),
                                    )
                                    .await
                                    .is_err()
                                    {
                                        break;
                                    }
                                }
                                Some(Err(err)) => {
                                    failed = Some(err);
                                    break;
                                }
                                None => break,
                            }
                        }
                        if !cancel.is_cancelled() {
                            if let Some(err) = failed {
                                let _ = send_mux_json(
                                    &out_tx,
                                    &json!({
                                        "type": "error",
                                        "streamId": stream_id,
                                        "error": err,
                                    }),
                                )
                                .await;
                            } else {
                                let _ = send_mux_json(
                                    &out_tx,
                                    &json!({
                                        "type": "end",
                                        "streamId": stream_id,
                                    }),
                                )
                                .await;
                            }
                        }
                    }
                }
                streams
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&stream_id);
            });
            true
        }
        ClientMuxFrame::Item { stream_id, value } => {
            let outcome = {
                let mut guard = streams
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(ctrl) = guard.get_mut(&stream_id) else {
                    return true;
                };
                if ctrl.ended {
                    let removed = guard.remove(&stream_id);
                    Err((
                        removed,
                        RemoteError::new(
                            "gateway/protocol",
                            "Uplink frame received after uplink-end",
                            Value::Null,
                        ),
                    ))
                } else if let Some(tx) = &ctrl.uplink_tx {
                    match tx.try_send(value) {
                        Ok(()) => Ok(()),
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            let removed = guard.remove(&stream_id);
                            Err((
                                removed,
                                RemoteError::new(
                                    "gateway/uplink-overflow",
                                    "Stream uplink inbox exceeded limit",
                                    Value::Null,
                                ),
                            ))
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
                    }
                } else {
                    Ok(())
                }
            };
            if let Err((removed, err)) = outcome {
                if let Some(ctrl) = removed {
                    ctrl.cancel.cancel();
                }
                let _ = send_mux_json(
                    out_tx,
                    &json!({
                        "type": "error",
                        "streamId": stream_id,
                        "error": err,
                    }),
                )
                .await;
            }
            true
        }
        ClientMuxFrame::End { stream_id } => {
            if let Some(ctrl) = streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(&stream_id)
            {
                ctrl.ended = true;
                ctrl.uplink_tx.take();
            }
            true
        }
        ClientMuxFrame::Cancel { stream_id } => {
            if let Some(ctrl) = streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&stream_id)
            {
                ctrl.cancel.cancel();
            }
            true
        }
    }
}

async fn send_mux_json(out_tx: &mpsc::Sender<Message>, value: &Value) -> Result<(), ()> {
    let encoded = serde_json::to_string(value).map_err(|_| ())?;
    out_tx
        .send(Message::Text(encoded.into()))
        .await
        .map_err(|_| ())
}

pub(crate) fn random_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
