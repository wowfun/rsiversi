//! Multiplexed `/api/v2/mux` (`rsi-mux-v2`) WebSocket transport over loopback HTTP/1.1 and production TLS.

use crate::{
    access::Caller,
    delivery::Delivery,
    policy::one,
    server::{Body, State, full, operation},
};
use bytes::Bytes;
use futures_util::{
    SinkExt, StreamExt,
    future::{AbortHandle, Abortable, BoxFuture, abortable},
    stream::FuturesUnordered,
};
use http::{Method, Request, Response, StatusCode, Version};
use hyper::{
    body::{Body as _, Incoming},
    upgrade::OnUpgrade,
};
use hyper_util::rt::TokioIo;
use rsi_api_protocol::{
    ApiAdmission, ApiError, ApiInvocation, ApiMessage, ApiOutput, ApiStream, ByteAccumulator,
    DeviceId, MAXIMUM_API_BYTES, MUX_PATH, OperationClass, Result, RetainedBytes,
    mux::{
        MUX_BINARY_CHUNK_HEADER_BYTES, MUX_CHUNK_BYTES, MUX_COALESCE_BYTES,
        MUX_MAX_CLIENT_FRAME_BYTES, MUX_MAX_STREAM_CREDITS, MUX_STREAM_INITIAL_CREDITS,
        MuxBeginHeader, MuxCallHeader, MuxClientTextFrame, MuxCreditHeader, MuxFrameKind,
        MuxPreface, MuxServerFrame, decode_mux_client_text_frame, decode_mux_frame,
        encode_mux_server_frames,
    },
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{Semaphore, mpsc};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        protocol::{Role, WebSocketConfig},
    },
};
use tokio_util::sync::CancellationToken;

const MUX_SCRATCH_BYTES: usize = 256 * 1024;

type Socket = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;

pub(crate) fn is_mux_path(request: &Request<Incoming>) -> bool {
    request.uri().path() == MUX_PATH
}

pub(crate) struct PendingMux {
    upgrade: OnUpgrade,
    caller: Caller,
    browser_owner: DeviceId,
    guest: Option<(DeviceId, rsi_api_device_api::BrowserDescription)>,
    scratch: rsi_api_protocol::ByteReservation,
    delivery: Option<Arc<Delivery>>,
}

fn check_forbidden_headers(headers: &http::HeaderMap) -> Result<()> {
    rsi_counters::observe!(Verification);
    for name in [
        "authorization",
        "x-rsi-expected-device",
        "x-rsi-host-epoch",
        "x-rsi-csrf",
        "x-rsi-wire-version",
    ] {
        if headers.contains_key(name) {
            return Err(ApiError::Unauthorized);
        }
    }
    if let Some(site) = one(headers, "sec-fetch-site")?
        && site != "same-origin"
    {
        return Err(ApiError::Unauthorized);
    }
    Ok(())
}

pub(crate) async fn prepare_h1(
    state: &State,
    mut request: Request<Incoming>,
    delivery: &Delivery,
) -> Result<(Response<Body>, PendingMux)> {
    state.access.fence(&request)?;
    if rsi_counters::observe!(Verification, request.version() != Version::HTTP_11)
        || request.method() != Method::GET
        || request.uri().query().is_some()
        || !request.body().is_end_stream()
    {
        return Err(ApiError::Unauthorized);
    }
    let headers = request.headers();
    check_forbidden_headers(headers)?;
    for name in [
        "upgrade",
        "connection",
        "sec-websocket-key",
        "sec-websocket-version",
    ] {
        one(headers, name)?;
    }
    let mut response =
        tokio_tungstenite::tungstenite::handshake::server::create_response_with_body(
            &request,
            || full(Bytes::new()),
        )
        .map_err(|_| ApiError::Invalid("invalid mux handshake".into()))?;
    let (pending, protocol) = prepare_mux(state, &mut request, delivery).await?;
    response
        .headers_mut()
        .insert("sec-websocket-protocol", protocol);
    Ok((response, pending))
}

async fn prepare_mux(
    state: &State,
    request: &mut Request<Incoming>,
    delivery: &Delivery,
) -> Result<(PendingMux, http::HeaderValue)> {
    let headers = request.headers();
    let protocol = one(headers, "sec-websocket-protocol")?.ok_or(ApiError::Unauthorized)?;
    let preface = MuxPreface::parse(protocol)?;
    let caller = state
        .access
        .authenticate_mux_socket(headers, &preface.device)?;
    rsi_counters::observe!(Verification);
    if preface.epoch != state.epoch {
        return Err(ApiError::ShuttingDown);
    }
    let browser_owner = state.browser_principal().await?;
    let guest = (state.pairing.is_some() && preface.device != browser_owner).then(|| {
        (
            preface.device,
            crate::browser_description::describe(headers),
        )
    });
    let protocol = headers[http::header::SEC_WEBSOCKET_PROTOCOL].clone();
    let scratch = state.socket_scratch.reserve(MUX_SCRATCH_BYTES)?;
    delivery.admit(ApiAdmission::new(Arc::new(())));
    Ok((
        PendingMux {
            upgrade: hyper::upgrade::on(request),
            caller,
            browser_owner,
            guest,
            scratch,
            delivery: None,
        },
        protocol,
    ))
}

pub(crate) async fn prepare_h2(
    state: &Arc<State>,
    mut request: Request<Incoming>,
    delivery: Arc<Delivery>,
    stop: CancellationToken,
) -> Result<Response<Body>> {
    state.access.fence(&request)?;
    let is_ws_connect = rsi_counters::observe!(Verification, request.version() == Version::HTTP_2)
        && request.method() == Method::CONNECT
        && request
            .extensions()
            .get::<hyper::ext::Protocol>()
            .is_some_and(|p| p.as_str().eq_ignore_ascii_case("websocket"))
        && request.uri().query().is_none();
    if !is_ws_connect {
        return Err(ApiError::Unauthorized);
    }
    check_forbidden_headers(request.headers())?;
    let (mut pending, header_value) = prepare_mux(state, &mut request, &delivery).await?;
    pending.delivery = Some(delivery);
    let owner = state.clone();
    state.execution.spawn_detached(async move {
        pending.run(owner, stop).await;
    });
    let mut response = Response::new(full(Bytes::new()));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert("sec-websocket-protocol", header_value);
    Ok(response)
}

enum OutPayload {
    Empty,
    Message(ApiMessage),
    Bytes(RetainedBytes),
    Static(Bytes),
}

struct OutFrame {
    kind: MuxFrameKind,
    mux_id: u32,
    payload: OutPayload,
    admission: Option<ApiAdmission>,
}

impl OutFrame {
    fn error(mux_id: u32, error: ApiError, admission: Option<ApiAdmission>, stream: bool) -> Self {
        let (kind, payload) = match error {
            ApiError::Domain(bytes) => (
                if stream {
                    MuxFrameKind::StreamDomainError
                } else {
                    MuxFrameKind::ReplyDomainError
                },
                OutPayload::Bytes(bytes),
            ),
            other => (
                if stream {
                    MuxFrameKind::StreamApiError
                } else {
                    MuxFrameKind::ReplyApiError
                },
                OutPayload::Static(crate::error::json(&other)),
            ),
        };
        Self {
            kind,
            mux_id,
            payload,
            admission,
        }
    }

    fn messages(&self) -> Result<impl Iterator<Item = Message> + '_> {
        let (json, binary) = self.parts();
        rsi_counters::observe!(Encoding);
        let text = std::str::from_utf8(json)
            .map_err(|_| ApiError::Invalid("mux JSON must be valid UTF-8".into()))?;
        Ok(
            encode_mux_server_frames(self.kind, self.mux_id, text, binary)?.map(
                |part| match part {
                    MuxServerFrame::Text(text) => Message::Text(text.into()),
                    MuxServerFrame::Binary(bytes) => Message::Binary(bytes.into()),
                },
            ),
        )
    }

    fn parts(&self) -> (&[u8], &[u8]) {
        match &self.payload {
            OutPayload::Empty => (&[], &[]),
            OutPayload::Message(msg) => (
                msg.json.as_bytes(),
                msg.binary.as_ref().map_or(&[], RetainedBytes::as_bytes),
            ),
            OutPayload::Bytes(bytes) => (bytes.as_bytes(), &[]),
            OutPayload::Static(bytes) => (bytes.as_ref(), &[]),
        }
    }
}

struct PendingInput {
    invocation: Box<dyn ApiInvocation>,
    accumulator: ByteAccumulator,
    declared: Option<usize>,
    retirement: AbortHandle,
}

struct ActiveCall {
    cancel: AbortHandle,
    credits: Option<Arc<Semaphore>>,
}

struct MuxSession<'a> {
    state: &'a State,
    caller: &'a Caller,
    browser_owner: DeviceId,
    control_tx: &'a mpsc::Sender<OutFrame>,
    data_tx: &'a mpsc::Sender<OutFrame>,
    pending: HashMap<u32, PendingInput>,
    active: HashMap<u32, ActiveCall>,
    jobs: FuturesUnordered<Abortable<BoxFuture<'a, u32>>>,
}

impl PendingMux {
    pub async fn run(self, state: Arc<State>, stop: CancellationToken) {
        let Self {
            upgrade,
            caller,
            browser_owner,
            guest,
            scratch,
            delivery,
        } = self;
        let _scratch = scratch;
        let _delivery = delivery;
        let deadline = state.execution.deadline_after(Duration::from_secs(15));
        let Ok(Ok(upgraded)) = deadline.timeout(upgrade).await else {
            return;
        };
        let config = WebSocketConfig::default()
            .read_buffer_size(8 * 1024)
            .write_buffer_size(MUX_COALESCE_BYTES + 1024)
            .max_write_buffer_size(MAXIMUM_API_BYTES + MUX_COALESCE_BYTES + 4096)
            .max_message_size(Some(MUX_MAX_CLIENT_FRAME_BYTES))
            .max_frame_size(Some(MUX_MAX_CLIENT_FRAME_BYTES))
            .accept_unmasked_frames(false);
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config))
                .await;
        let _presence = state
            .pairing
            .as_ref()
            .zip(guest.as_ref())
            .map(|(endpoint, (id, description))| endpoint.connect(id, *description));
        let (sink, mut source) = socket.split();
        let session_stop = stop.child_token();
        let (control_tx, control_rx) = mpsc::channel::<OutFrame>(32);
        let (data_tx, data_rx) = mpsc::channel::<OutFrame>(128);
        let (ping_tx, ping_rx) = mpsc::channel::<Bytes>(8);
        let writer_stop = session_stop.clone();
        let writer_revoked = caller.revoked.clone();
        let writer = state.execution.spawn(async move {
            let _ = writer_loop(
                sink,
                control_rx,
                data_rx,
                ping_rx,
                writer_stop,
                writer_revoked,
            )
            .await;
        });

        let mut session = MuxSession {
            state: &state,
            caller: &caller,
            browser_owner,
            control_tx: &control_tx,
            data_tx: &data_tx,
            pending: HashMap::new(),
            active: HashMap::new(),
            jobs: FuturesUnordered::new(),
        };

        loop {
            let next = tokio::select! {
                biased;
                () = session_stop.cancelled() => break,
                () = caller.revoked.cancelled() => break,
                Some(done) = session.jobs.next(), if !session.jobs.is_empty() => {
                    // Cancelled jobs no longer own their IDs, which the peer can reuse immediately.
                    if let Ok(id) = done {
                        if let Some(input) = session.pending.remove(&id) {
                            session.send_reply_error(Some(input.invocation), id, ApiError::ShuttingDown).await;
                        } else {
                            session.active.remove(&id);
                        }
                    }
                    continue;
                }
                msg = source.next() => msg,
            };
            let Some(Ok(message)) = next else { break };
            let result = match message {
                Message::Ping(payload) => {
                    let _ = ping_tx.try_send(payload);
                    continue;
                }
                Message::Pong(_) => continue,
                Message::Close(_) | Message::Frame(_) => break,
                Message::Text(text) => session.handle_text_frame(&text).await,
                Message::Binary(raw) => session.handle_binary_frame(&raw).await,
            };
            if result.is_err() {
                break;
            }
        }

        drop(session);
        session_stop.cancel();
        let _ = writer.await;
    }
}

impl<'a> MuxSession<'a> {
    fn sender(&self, class: OperationClass) -> &'a mpsc::Sender<OutFrame> {
        if class == OperationClass::Control {
            self.control_tx
        } else {
            self.data_tx
        }
    }

    fn watch(&self, job: BoxFuture<'a, u32>) -> AbortHandle {
        let (job, cancel) = abortable(job);
        self.jobs.push(job);
        cancel
    }

    async fn send_reply_error(
        &mut self,
        invocation: Option<Box<dyn ApiInvocation>>,
        mux_id: u32,
        error: ApiError,
    ) {
        let tx = invocation
            .as_ref()
            .map_or(self.data_tx, |call| self.sender(call.spec().class));
        let admission = invocation.map(|call| call.retain_admission());
        let _ = tx
            .send(OutFrame::error(mux_id, error, admission, false))
            .await;
    }

    async fn admit(&mut self, mux_id: u32, path: &str) -> Result<Option<Box<dyn ApiInvocation>>> {
        rsi_counters::observe!(Verification);
        if self.pending.contains_key(&mux_id) || self.active.contains_key(&mux_id) {
            return Err(ApiError::Invalid("duplicate mux_id".into()));
        }
        let result = operation(path).and_then(|op| {
            self.state.dispatch.admit_with_browser_owner(
                &op,
                self.caller.origin.clone(),
                Some(self.browser_owner.clone()),
            )
        });
        match result {
            Ok(invocation) => Ok(Some(invocation)),
            Err(err) => {
                self.send_reply_error(None, mux_id, err).await;
                Ok(None)
            }
        }
    }

    async fn open_call(
        &mut self,
        mux_id: u32,
        path: &str,
        body: &[u8],
        body_is_utf8: bool,
    ) -> Result<()> {
        let Some(invocation) = self.admit(mux_id, path).await? else {
            return Ok(());
        };
        let spec = invocation.spec();
        rsi_counters::observe!(Budgets);
        if body.len() > spec.maximum_request_bytes {
            self.send_reply_error(
                Some(invocation),
                mux_id,
                ApiError::Invalid("request exceeds registered bound".into()),
            )
            .await;
            return Ok(());
        }
        if !body_is_utf8
            && spec.encoding == rsi_api_protocol::RequestEncoding::Json
            && rsi_counters::observe!(Encoding, std::str::from_utf8(body)).is_err()
        {
            self.send_reply_error(
                Some(invocation),
                mux_id,
                ApiError::Invalid("JSON request must be valid UTF-8".into()),
            )
            .await;
            return Ok(());
        }
        let input = match invocation.input_budget().copy(body) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.send_reply_error(Some(invocation), mux_id, err).await;
                return Ok(());
            }
        };
        self.dispatch(mux_id, invocation, input);
        Ok(())
    }

    async fn begin_call(
        &mut self,
        mux_id: u32,
        path: &str,
        declared: Option<usize>,
        initial_body: &[u8],
    ) -> Result<()> {
        let Some(invocation) = self.admit(mux_id, path).await? else {
            return Ok(());
        };
        let spec = invocation.spec();
        if declared.is_some_and(|n| n > spec.maximum_request_bytes) {
            self.send_reply_error(
                Some(invocation),
                mux_id,
                ApiError::Invalid("declared length exceeds registered bound".into()),
            )
            .await;
            return Ok(());
        }
        let mut accumulator = match ByteAccumulator::new(
            &invocation.input_budget(),
            declared.unwrap_or(spec.maximum_request_bytes),
        ) {
            Ok(acc) => acc,
            Err(err) => {
                self.send_reply_error(Some(invocation), mux_id, err).await;
                return Ok(());
            }
        };
        if let Err(err) = accumulator.append(initial_body) {
            self.send_reply_error(Some(invocation), mux_id, err).await;
            return Ok(());
        }
        let retiring = invocation.retiring();
        let retirement = self.watch(Box::pin(async move {
            retiring.cancelled().await;
            mux_id
        }));
        self.pending.insert(
            mux_id,
            PendingInput {
                invocation,
                accumulator,
                declared,
                retirement,
            },
        );
        Ok(())
    }

    fn take_pending(&mut self, mux_id: u32) -> Option<PendingInput> {
        let pending = self.pending.remove(&mux_id)?;
        pending.retirement.abort();
        Some(pending)
    }

    async fn finish_call(&mut self, mux_id: u32) -> Result<()> {
        let Some(pending) = self.take_pending(mux_id) else {
            return Ok(());
        };
        let input = match pending.accumulator.finish_compact() {
            Ok(bytes) => bytes,
            Err(err) => {
                self.send_reply_error(Some(pending.invocation), mux_id, err)
                    .await;
                return Ok(());
            }
        };
        if pending.declared.is_some_and(|d| d != input.len()) {
            self.send_reply_error(
                Some(pending.invocation),
                mux_id,
                ApiError::Invalid("incomplete mux request body".into()),
            )
            .await;
            return Ok(());
        }
        self.dispatch(mux_id, pending.invocation, input);
        Ok(())
    }

    async fn abort_pending(&mut self, mux_id: u32) -> Result<()> {
        if self.take_pending(mux_id).is_some() {
            let _ = self
                .control_tx
                .send(OutFrame {
                    kind: MuxFrameKind::PendingAborted,
                    mux_id,
                    payload: OutPayload::Empty,
                    admission: None,
                })
                .await;
        } else if let Some(active) = self.active.remove(&mux_id) {
            active.cancel.abort();
        }
        Ok(())
    }

    fn grant_credit(&self, mux_id: u32, json: &[u8]) -> Result<()> {
        rsi_counters::observe!(Serialization);
        let header: MuxCreditHeader = serde_json::from_slice(json)
            .map_err(|_| ApiError::Invalid("invalid GrantCredit header".into()))?;
        if header.credits == 0 {
            return Err(ApiError::Invalid(
                "GrantCredit requires positive credits".into(),
            ));
        }
        if let Some(credits) = self
            .active
            .get(&mux_id)
            .and_then(|call| call.credits.as_ref())
        {
            // Only the socket reader grants credits.
            let grant = header.credits as usize;
            if grant > MUX_MAX_STREAM_CREDITS as usize - credits.available_permits() {
                return Err(ApiError::Invalid("stream credit window overflow".into()));
            }
            credits.add_permits(grant);
        }
        Ok(())
    }

    fn close_stream(&mut self, mux_id: u32) {
        if let std::collections::hash_map::Entry::Occupied(call) = self.active.entry(mux_id)
            && call.get().credits.is_some()
        {
            call.remove().cancel.abort();
        }
    }

    async fn handle_text_frame(&mut self, text: &str) -> Result<()> {
        match decode_mux_client_text_frame(text)? {
            MuxClientTextFrame::OpenCall { mux_id, path, body } => {
                self.open_call(mux_id, path, body.as_bytes(), true).await
            }
            MuxClientTextFrame::BeginCall {
                mux_id,
                content_length,
                path,
                body,
            } => {
                self.begin_call(
                    mux_id,
                    path,
                    content_length.map(|n| n as usize),
                    body.as_bytes(),
                )
                .await
            }
            MuxClientTextFrame::CallFinish { mux_id } => self.finish_call(mux_id).await,
            MuxClientTextFrame::AbortPending { mux_id } => self.abort_pending(mux_id).await,
            MuxClientTextFrame::GrantCredit { mux_id, json } => {
                self.grant_credit(mux_id, json.as_bytes())
            }
            MuxClientTextFrame::CloseStream { mux_id } => {
                self.close_stream(mux_id);
                Ok(())
            }
        }
    }

    async fn handle_binary_frame(&mut self, raw: &[u8]) -> Result<()> {
        let frame = decode_mux_frame(raw)?;
        match frame.kind {
            MuxFrameKind::OpenCall => {
                rsi_counters::observe!(Serialization);
                let Ok(header) = serde_json::from_slice::<MuxCallHeader>(frame.json) else {
                    self.send_reply_error(
                        None,
                        frame.mux_id,
                        ApiError::Invalid("invalid mux call header".into()),
                    )
                    .await;
                    return Ok(());
                };
                self.open_call(frame.mux_id, &header.path, frame.binary, false)
                    .await
            }
            MuxFrameKind::BeginCall => {
                rsi_counters::observe!(Serialization);
                let Ok(header) = serde_json::from_slice::<MuxBeginHeader>(frame.json) else {
                    self.send_reply_error(
                        None,
                        frame.mux_id,
                        ApiError::Invalid("invalid mux begin header".into()),
                    )
                    .await;
                    return Ok(());
                };
                self.begin_call(
                    frame.mux_id,
                    &header.path,
                    header.content_length.map(|n| n as usize),
                    frame.binary,
                )
                .await
            }
            MuxFrameKind::CallData => {
                if !frame.json.is_empty() {
                    return Err(ApiError::Invalid("CallData carries no JSON".into()));
                }
                let Some(entry) = self.pending.get_mut(&frame.mux_id) else {
                    return Ok(());
                };
                if let Err(err) = entry.accumulator.append(frame.binary) {
                    let removed = self.take_pending(frame.mux_id).expect("checked");
                    self.send_reply_error(Some(removed.invocation), frame.mux_id, err)
                        .await;
                }
                Ok(())
            }
            MuxFrameKind::CallFinish => {
                if !frame.json.is_empty() || !frame.binary.is_empty() {
                    return Err(ApiError::Invalid("CallFinish carries no payload".into()));
                }
                self.finish_call(frame.mux_id).await
            }
            MuxFrameKind::AbortPending => self.abort_pending(frame.mux_id).await,
            MuxFrameKind::GrantCredit => {
                if !frame.binary.is_empty() {
                    return Err(ApiError::Invalid(
                        "GrantCredit carries no binary bytes".into(),
                    ));
                }
                self.grant_credit(frame.mux_id, frame.json)
            }
            MuxFrameKind::CloseStream => {
                self.close_stream(frame.mux_id);
                Ok(())
            }
            _ => Err(ApiError::Invalid("server frame sent by client".into())),
        }
    }

    fn dispatch(&mut self, mux_id: u32, invocation: Box<dyn ApiInvocation>, input: RetainedBytes) {
        let class = invocation.spec().class;
        let tx = self.sender(class);
        let admission = invocation.retain_admission();
        let window = (class == OperationClass::Subscription).then(|| {
            (
                Arc::new(Semaphore::new(MUX_STREAM_INITIAL_CREDITS as usize)),
                invocation.retiring(),
            )
        });
        let credits = window.as_ref().map(|(credits, _)| credits.clone());
        // Invoke now. The registry owns mutations even if this waiter is cancelled unpolled.
        let response = invocation.invoke(input);
        let cancel = self.watch(Box::pin(async move {
            match response.await {
                Ok(ApiOutput::Reply(message)) => {
                    let _ = tx
                        .send(OutFrame {
                            kind: MuxFrameKind::ReplyOk,
                            mux_id,
                            payload: OutPayload::Message(message),
                            admission: Some(admission),
                        })
                        .await;
                }
                Ok(ApiOutput::Stream(stream)) => {
                    let (credits, retiring) = window.expect("registered subscription");
                    deliver_stream(tx, mux_id, admission, stream, &credits, retiring).await;
                }
                Err(err) => {
                    let _ = tx
                        .send(OutFrame::error(mux_id, err, Some(admission), false))
                        .await;
                }
            }
            mux_id
        }));
        self.active.insert(mux_id, ActiveCall { cancel, credits });
    }
}

async fn deliver_stream(
    tx: &mpsc::Sender<OutFrame>,
    mux_id: u32,
    admission: ApiAdmission,
    mut stream: ApiStream,
    credits: &Semaphore,
    retiring: CancellationToken,
) {
    if tx
        .send(OutFrame {
            kind: MuxFrameKind::StreamReady,
            mux_id,
            payload: OutPayload::Empty,
            admission: Some(admission.clone()),
        })
        .await
        .is_err()
    {
        return;
    }

    let error = loop {
        let item = tokio::select! {
            biased;
            () = retiring.cancelled() => break Some(ApiError::ShuttingDown),
            result = async {
                credits.acquire().await.expect("credit window never closes").forget();
                stream.next().await
            } => result,
        };
        let message = match item {
            Some(Ok(message)) => message,
            Some(Err(error)) => break Some(error),
            None => break None,
        };
        if tx
            .send(OutFrame {
                kind: MuxFrameKind::StreamItem,
                mux_id,
                payload: OutPayload::Message(message),
                admission: Some(admission.clone()),
            })
            .await
            .is_err()
        {
            return;
        }
    };
    if let Some(err) = error {
        let _ = tx
            .send(OutFrame::error(mux_id, err, Some(admission.clone()), true))
            .await;
    }
    let _ = tx
        .send(OutFrame {
            kind: MuxFrameKind::StreamEnd,
            mux_id,
            payload: OutPayload::Empty,
            admission: Some(admission),
        })
        .await;
}

struct MuxWriter {
    sink: futures_util::stream::SplitSink<Socket, Message>,
    buffered: usize,
    retained: Vec<ApiAdmission>,
}

impl MuxWriter {
    async fn feed(&mut self, message: Message) -> Result<()> {
        rsi_counters::observe!(Budgets);
        if self.buffered + message.len() > MUX_SCRATCH_BYTES {
            self.flush().await?;
        }
        self.buffered += message.len();
        self.sink
            .feed(message)
            .await
            .map_err(|_| ApiError::Invalid("mux write failed".into()))
    }

    async fn flush(&mut self) -> Result<()> {
        self.sink
            .flush()
            .await
            .map_err(|_| ApiError::Invalid("mux flush failed".into()))?;
        self.retained.clear();
        self.buffered = 0;
        Ok(())
    }

    async fn control(&mut self, frame: OutFrame) -> Result<()> {
        for message in frame.messages()? {
            self.feed(message).await?;
        }
        self.retained.extend(frame.admission);
        Ok(())
    }

    async fn drain_priority(
        &mut self,
        control_rx: &mut mpsc::Receiver<OutFrame>,
        ping_rx: &mut mpsc::Receiver<Bytes>,
    ) -> Result<()> {
        while let Ok(pong) = ping_rx.try_recv() {
            self.feed(Message::Pong(pong)).await?;
        }
        while let Ok(frame) = control_rx.try_recv() {
            self.control(frame).await?;
        }
        self.flush().await
    }

    async fn data_batch(
        &mut self,
        mut frame: OutFrame,
        data_rx: &mut mpsc::Receiver<OutFrame>,
        control_rx: &mut mpsc::Receiver<OutFrame>,
        ping_rx: &mut mpsc::Receiver<Bytes>,
    ) -> Result<()> {
        loop {
            let (json, binary) = frame.parts();
            let chunked = rsi_counters::observe!(Budgets, json.len() > MUX_CHUNK_BYTES)
                || rsi_counters::observe!(Budgets, binary.len() > MUX_CHUNK_BYTES);
            for (index, message) in frame.messages()?.enumerate() {
                if index == 0 && self.buffered != 0 {
                    // A small envelope and its optional attachment share a flush.
                    let attachment = if binary.is_empty() {
                        0
                    } else {
                        MUX_BINARY_CHUNK_HEADER_BYTES + binary.len()
                    };
                    if chunked || self.buffered + message.len() + attachment > MUX_COALESCE_BYTES {
                        self.flush().await?;
                    }
                }
                if chunked && (!control_rx.is_empty() || !ping_rx.is_empty()) {
                    self.drain_priority(control_rx, ping_rx).await?;
                }
                self.feed(message).await?;
            }
            self.retained.extend(frame.admission);
            if chunked
                || self.buffered >= MUX_COALESCE_BYTES
                || !control_rx.is_empty()
                || !ping_rx.is_empty()
            {
                break;
            }
            let Ok(next) = data_rx.try_recv() else { break };
            frame = next;
        }
        self.flush().await
    }
}

async fn writer_loop(
    sink: futures_util::stream::SplitSink<Socket, Message>,
    mut control_rx: mpsc::Receiver<OutFrame>,
    mut data_rx: mpsc::Receiver<OutFrame>,
    mut ping_rx: mpsc::Receiver<Bytes>,
    stop: CancellationToken,
    revoked: CancellationToken,
) -> Result<()> {
    let _stop_on_exit = stop.clone().drop_guard();
    let mut writer = MuxWriter {
        sink,
        buffered: 0,
        retained: Vec::new(),
    };
    loop {
        tokio::select! {
            biased;
            () = stop.cancelled() => break,
            () = revoked.cancelled() => break,
            Some(pong) = ping_rx.recv() => writer.feed(Message::Pong(pong)).await?,
            Some(ctrl) = control_rx.recv() => writer.control(ctrl).await?,
            Some(first) = data_rx.recv() => {
                writer.data_batch(first, &mut data_rx, &mut control_rx, &mut ping_rx).await?;
                continue;
            }
            else => break,
        }
        writer.drain_priority(&mut control_rx, &mut ping_rx).await?;
    }
    let _ = writer.sink.close().await;
    Ok(())
}
