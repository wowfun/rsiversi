use super::{MAXIMUM_WS_OUTBOUND_QUEUE, PluginHttpIngress, ResolvedPluginDispatch};
use crate::drain::HostPeer;
use base64::Engine as _;
use futures_util::{Sink, SinkExt as _, Stream, StreamExt as _};
use rsi_extension::Error as ExtensionError;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::{
    self, Message,
    protocol::{CloseFrame, frame::coding::CloseCode},
};
use tokio_util::sync::CancellationToken;

const CLOSE_TIMEOUT: Duration = Duration::from_millis(200);

/// Outbound server-push WebSocket command queued from Node to an active browser socket.
#[derive(Debug)]
pub enum WsServerCommand {
    /// UTF-8 text frame.
    Text(String),
    /// Raw binary frame.
    Binary(Vec<u8>),
    /// Explicit WebSocket close frame.
    Close(u16, String),
}

/// Bounded full-duplex WebSocket connection hub supporting server→client push frames over transport v3.
#[derive(Debug, Default)]
pub struct PluginWsHub {
    seq: AtomicU64,
    sockets: Mutex<BTreeMap<String, mpsc::Sender<WsServerCommand>>>,
}

struct Registration<'a> {
    hub: &'a PluginWsHub,
    id: String,
    replies: mpsc::Sender<WsServerCommand>,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.hub
            .sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

impl PluginWsHub {
    fn register(&self) -> (Registration<'_>, mpsc::Receiver<WsServerCommand>) {
        let id = format!("ws-{}", self.seq.fetch_add(1, Ordering::Relaxed) + 1);
        let (replies, rx) = mpsc::channel(MAXIMUM_WS_OUTBOUND_QUEUE);
        self.sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), replies.clone());
        (
            Registration {
                hub: self,
                id,
                replies,
            },
            rx,
        )
    }

    /// Number of currently tracked active WebSockets.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Queues one server-pushed frame to `ws_id`, applying bounded backpressure if the browser is slow.
    pub async fn send_frame(
        &self,
        ws_id: &str,
        cmd: WsServerCommand,
        cancellation: CancellationToken,
    ) -> rsi_extension::Result<()> {
        let tx = self
            .sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(ws_id)
            .cloned()
            .ok_or_else(|| ExtensionError::Remote(format!("unknown WebSocket id `{ws_id}`")))?;
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(ExtensionError::Cancelled),
            res = tx.send(cmd) => res.map_err(|_| ExtensionError::Remote("WebSocket closed".into())),
        }
    }
}

fn restart_frame() -> CloseFrame {
    CloseFrame {
        code: CloseCode::Restart,
        reason: "service restart".into(),
    }
}

async fn close_socket(socket: &mut (impl Sink<Message> + Unpin), frame: Option<CloseFrame>) {
    let _ = timeout(CLOSE_TIMEOUT, async {
        if let Some(frame) = frame {
            let _ = socket.send(Message::Close(Some(frame))).await;
        }
        let _ = socket.close().await;
    })
    .await;
}

async fn write_frames(
    sink: &mut (impl Sink<Message> + Unpin),
    mut outbound: mpsc::Receiver<WsServerCommand>,
) -> Option<CloseFrame> {
    while let Some(command) = outbound.recv().await {
        let message = match command {
            WsServerCommand::Text(text) => Message::Text(text.into()),
            WsServerCommand::Binary(bytes) => Message::Binary(bytes.into()),
            WsServerCommand::Close(code, reason) => {
                return Some(CloseFrame {
                    code: CloseCode::from(code),
                    reason: reason.into(),
                });
            }
        };
        sink.send(message).await.ok()?;
    }
    None
}

impl Registration<'_> {
    async fn read_frames(
        &self,
        mut incoming: impl Stream<Item = tungstenite::Result<Message>> + Unpin,
        peer: &dyn HostPeer,
        dispatch: &ResolvedPluginDispatch,
        open: Value,
        stop: CancellationToken,
    ) {
        // Peers that only implement ws_frame can decline the open notification.
        let _ = peer
            .request("plugin_host.ws_open", open, stop.clone())
            .await;
        while let Some(Ok(frame)) = incoming.next().await {
            let (field, data) = match frame {
                Message::Text(text) => ("text", text.to_string()),
                Message::Binary(bytes) => (
                    "binary_base64",
                    base64::engine::general_purpose::STANDARD.encode(bytes),
                ),
                Message::Close(_) => return,
                _ => continue,
            };
            let mut payload = json!({
                "ws_id": self.id,
                "plugin": dispatch.plugin_slug,
                "path": dispatch.subpath,
            });
            payload[field] = Value::String(data);
            let Ok(mut reply) = peer
                .request("plugin_host.ws_frame", payload, stop.clone())
                .await
            else {
                return;
            };
            if let Some(Value::String(text)) = reply.get_mut("reply_text")
                && self
                    .replies
                    .send(WsServerCommand::Text(std::mem::take(text)))
                    .await
                    .is_err()
            {
                return;
            }
        }
    }
}

impl PluginHttpIngress {
    pub(super) async fn serve_socket(
        &self,
        mut socket: impl Stream<Item = tungstenite::Result<Message>> + Sink<Message> + Unpin,
        dispatch: &ResolvedPluginDispatch,
        retired: &CancellationToken,
        is_owner: bool,
        parts: http::request::Parts,
    ) {
        if dispatch.route_revoked.is_cancelled() {
            return close_socket(&mut socket, Some(restart_frame())).await;
        }
        let Ok(_permit) = self.ws_slots.try_acquire() else {
            return close_socket(
                &mut socket,
                Some(CloseFrame {
                    code: CloseCode::Again,
                    reason: "plugin websocket capacity exhausted".into(),
                }),
            )
            .await;
        };
        let Ok(_guard) = self.generation.enter_stream_or_upgrade() else {
            return close_socket(&mut socket, Some(restart_frame())).await;
        };
        let draining = self.generation.draining_token();
        let (registration, outbound) = self.ws_hub.register();
        let headers: Vec<_> = parts
            .headers
            .iter()
            .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)))
            .collect();
        let open = json!({
            "ws_id": registration.id,
            "plugin": dispatch.plugin_slug,
            "path": dispatch.subpath,
            "query": parts.uri.query(),
            "headers": headers,
            "is_owner": is_owner,
            "bound_route_id": dispatch.bound_route_id,
            "route_generation": dispatch.route_generation,
        });

        let (mut sink, stream) = socket.split();
        let peer = self.generation.peer().as_ref();
        // Cancellation owns the whole exchange, including pending I/O and queue admission.
        let (close, restart) = tokio::select! {
            biased;
            () = draining.cancelled() => (Some(restart_frame()), true),
            () = retired.cancelled() => (Some(restart_frame()), true),
            () = dispatch.route_revoked.cancelled() => (Some(restart_frame()), true),
            frame = write_frames(&mut sink, outbound) => (frame, false),
            () = registration.read_frames(stream, peer, dispatch, open, draining.child_token()) => (None, false),
        };
        let notify = (!draining.is_cancelled()).then(|| {
            json!({
                "ws_id": registration.id,
                "plugin": dispatch.plugin_slug,
                "path": dispatch.subpath,
                "restart": restart,
            })
        });
        drop(registration);
        tokio::join!(close_socket(&mut sink, close), async {
            if let Some(payload) = notify {
                let _ = timeout(
                    CLOSE_TIMEOUT,
                    peer.request("plugin_host.ws_close", payload, draining.child_token()),
                )
                .await;
            }
        },);
    }
}

#[cfg(test)]
mod tests;
