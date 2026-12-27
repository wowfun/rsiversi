use super::*;
use crate::{HostGeneration, PluginRouteAccess};
use async_trait::async_trait;
use rsi_extension::RequestFailure;
use std::sync::Arc;
use tokio::{io::DuplexStream, task::JoinHandle};
use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

#[derive(Debug)]
struct Peer(mpsc::UnboundedSender<Value>);

#[async_trait]
impl HostPeer for Peer {
    async fn request(
        &self,
        method: &str,
        payload: Value,
        _: CancellationToken,
    ) -> Result<Value, RequestFailure> {
        match method {
            "plugin_host.ws_open" | "plugin_host.ws_close" => {
                self.0.send(payload).unwrap();
                Ok(json!({}))
            }
            "plugin_host.ws_frame" if payload["text"] == "hold" => {
                self.0.send(payload).unwrap();
                std::future::pending().await
            }
            "plugin_host.ws_frame" => Ok(json!({"reply_text":payload["binary_base64"]})),
            _ => panic!("unexpected call {method}"),
        }
    }

    async fn shutdown(&self) -> rsi_extension::Result<()> {
        Ok(())
    }
}

struct Socket {
    ingress: Arc<PluginHttpIngress>,
    calls: mpsc::UnboundedReceiver<Value>,
    task: JoinHandle<()>,
    browser: WebSocketStream<DuplexStream>,
    id: String,
}

impl Socket {
    async fn open() -> Self {
        let (peer, mut calls) = mpsc::unbounded_channel();
        let generation = HostGeneration::new("one", Arc::new(Peer(peer)), 1, vec![]);
        let ingress = Arc::new(PluginHttpIngress::new(
            "default",
            generation,
            BTreeMap::from([("inspector".into(), PluginRouteAccess::OwnerOnly)]),
        ));
        let (server, client) = tokio::io::duplex(128);
        let handler = ingress.clone();
        let task = tokio::spawn(async move {
            let socket = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
            let (parts, ()) = http::Request::get("/plugins-http/default/inspector/ws?x=1")
                .body(())
                .unwrap()
                .into_parts();
            let dispatch = handler.resolve_dispatch(parts.uri.path()).unwrap();
            handler
                .serve_socket(socket, &dispatch, &CancellationToken::new(), true, parts)
                .await;
        });
        let browser = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let open = calls.recv().await.unwrap();
        assert_eq!(open["path"], "/ws");
        assert_eq!(open["query"], "x=1");
        assert_eq!(ingress.ws_hub.active_count(), 1);
        let id = open["ws_id"].as_str().unwrap().to_owned();
        Self {
            ingress,
            calls,
            task,
            browser,
            id,
        }
    }

    async fn push(&self, frame: WsServerCommand) {
        self.ingress
            .ws_hub
            .send_frame(&self.id, frame, CancellationToken::new())
            .await
            .unwrap();
    }

    async fn receive(&mut self) -> Message {
        timeout(Duration::from_secs(1), self.browser.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn server_can_push_during_frame_rpc_and_route_removal_closes_the_socket() {
    let mut socket = Socket::open().await;
    socket
        .browser
        .send(Message::binary(vec![1, 2, 3]))
        .await
        .unwrap();
    assert_eq!(socket.receive().await, Message::text("AQID"));
    socket.browser.send(Message::text("hold")).await.unwrap();
    assert_eq!(socket.calls.recv().await.unwrap()["text"], "hold");
    socket.push(WsServerCommand::Text("push".into())).await;
    assert_eq!(socket.receive().await, Message::text("push"));
    socket
        .ingress
        .update_routes(BTreeMap::new(), vec![])
        .unwrap();
    assert_eq!(
        socket.receive().await,
        Message::Close(Some(restart_frame()))
    );
    assert_eq!(socket.calls.recv().await.unwrap()["restart"], true);
    socket.task.await.unwrap();
    assert_eq!(socket.ingress.ws_hub.active_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn stalled_network_write_cannot_hold_generation_drain() {
    let socket = Socket::open().await;
    socket.push(WsServerCommand::Binary(vec![1; 1024])).await;
    // Once all slots fill, the writer has taken the first frame, larger than the pipe.
    for _ in 0..MAXIMUM_WS_OUTBOUND_QUEUE {
        socket.push(WsServerCommand::Text("queued".into())).await;
    }
    let generation = &socket.ingress.generation;
    assert_eq!(generation.snapshot().2.active_streams_and_upgrades, 1);
    assert!(
        timeout(
            Duration::from_secs(1),
            generation.drain_and_retire(Duration::from_secs(5))
        )
        .await
        .unwrap()
    );
    socket.task.await.unwrap();
    assert_eq!(socket.ingress.ws_hub.active_count(), 0);
    assert_eq!(generation.snapshot().2.active_streams_and_upgrades, 0);
}

#[tokio::test]
async fn outer_transport_cancellation_removes_the_socket_and_its_admission() {
    let socket = Socket::open().await;
    socket.task.abort();
    assert!(socket.task.await.unwrap_err().is_cancelled());
    assert_eq!(socket.ingress.ws_hub.active_count(), 0);
    assert_eq!(
        socket
            .ingress
            .generation
            .snapshot()
            .2
            .active_streams_and_upgrades,
        0
    );
}
