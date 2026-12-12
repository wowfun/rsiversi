//! Multiplexed `/api/v2/mux` (`rsi-mux-v2`) WebSocket transport over loopback HTTP/1.1 and production TLS.

use crate::{
    access::Caller,
    delivery::Delivery,
    policy::one,
    server::{Body, State, full, operation},
};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{Method, Request, Response, StatusCode, Version};
use hyper::{
    body::{Body as _, Incoming},
    upgrade::OnUpgrade,
};
use hyper_util::rt::TokioIo;
use rsi_api_protocol::{
    ApiAdmission, ApiError, ApiInvocation, ApiMessage, ApiOutput, ByteAccumulator, DeviceId,
    MAXIMUM_API_BYTES, MUX_PATH, OperationClass, OperationEffect, OperationSpec, Result,
    RetainedBytes,
    mux::{
        MUX_CHUNK_BYTES, MUX_COALESCE_BYTES, MUX_MAX_CLIENT_FRAME_BYTES, MUX_MAX_STREAM_CREDITS,
        MUX_STREAM_INITIAL_CREDITS, MuxBeginHeader, MuxCallHeader, MuxClientTextFrame,
        MuxCreditHeader, MuxFrameKind, MuxPreface, decode_mux_client_text_frame, decode_mux_frame,
        encode_mux_binary_chunk, encode_mux_text_begin, encode_mux_text_end, encode_mux_text_frame,
        encode_mux_text_more, split_utf8_chunks,
    },
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        protocol::{Role, WebSocketConfig},
    },
};
use tokio_util::sync::CancellationToken;

const MUX_LANE_LIMITS: [usize; 3] = [4, 8, 12];
const MUX_SCRATCH_BYTES: usize = 256 * 1024;

type Socket = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;

pub(crate) fn is_mux_path(request: &Request<Incoming>) -> bool {
    request.uri().path() == MUX_PATH
}

pub(crate) struct PendingMux {
    upgrade: OnUpgrade,
    caller: Caller,
    browser_owner: DeviceId,
    scratch: rsi_api_protocol::ByteReservation,
    delivery: Option<Arc<Delivery>>,
}

fn check_forbidden_headers(headers: &http::HeaderMap) -> Result<()> {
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
    if request.version() != Version::HTTP_11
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
    let protocol = one(headers, "sec-websocket-protocol")?
        .ok_or(ApiError::Unauthorized)?
        .to_owned();
    let preface = MuxPreface::parse(&protocol)?;
    let mut response =
        tokio_tungstenite::tungstenite::handshake::server::create_response_with_body(
            &request,
            || full(Bytes::new()),
        )
        .map_err(|_| ApiError::Invalid("invalid mux handshake".into()))?;
    response.headers_mut().insert(
        "sec-websocket-protocol",
        protocol.parse().map_err(|_| ApiError::Unauthorized)?,
    );
    let caller = state
        .access
        .authenticate_mux_socket(request.headers(), &preface.device)?;
    if preface.epoch != state.epoch {
        return Err(ApiError::ShuttingDown);
    }
    let browser_owner = state.browser_principal().await?;
    let scratch = state.socket_scratch.reserve(MUX_SCRATCH_BYTES)?;
    delivery.admit(ApiAdmission::new(Arc::new(())));
    Ok((
        response,
        PendingMux {
            upgrade: hyper::upgrade::on(&mut request),
            caller,
            browser_owner,
            scratch,
            delivery: None,
        },
    ))
}

pub(crate) async fn prepare_h2(
    state: &Arc<State>,
    mut request: Request<Incoming>,
    delivery: Arc<Delivery>,
    stop: CancellationToken,
) -> Result<Response<Body>> {
    state.access.fence(&request)?;
    let is_ws_connect = request.version() == Version::HTTP_2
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
    let protocol = one(request.headers(), "sec-websocket-protocol")?
        .ok_or(ApiError::Unauthorized)?
        .to_owned();
    let preface = MuxPreface::parse(&protocol)?;
    let caller = state
        .access
        .authenticate_mux_socket(request.headers(), &preface.device)?;
    if preface.epoch != state.epoch {
        return Err(ApiError::ShuttingDown);
    }
    let browser_owner = state.browser_principal().await?;
    let scratch = state.socket_scratch.reserve(MUX_SCRATCH_BYTES)?;
    delivery.admit(ApiAdmission::new(Arc::new(())));
    let header_value: http::HeaderValue = protocol.parse().map_err(|_| ApiError::Unauthorized)?;
    let upgrade = hyper::upgrade::on(&mut request);
    let pending = PendingMux {
        upgrade,
        caller,
        browser_owner,
        scratch,
        delivery: Some(delivery),
    };
    let owner = state.clone();
    drop(state.execution.spawn(async move {
        pending.run(owner, stop).await;
    }));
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
    spec: OperationSpec,
    accumulator: ByteAccumulator,
    declared: Option<usize>,
    mux_permit: OwnedSemaphorePermit,
}

struct ActiveCall {
    cancel: CancellationToken,
}

struct StreamControl {
    credits: Arc<Notify>,
    available: Arc<AtomicU32>,
    close: CancellationToken,
}

struct MuxSession {
    state: Arc<State>,
    caller: Caller,
    browser_owner: DeviceId,
    lanes: [Arc<Semaphore>; 3],
    control_tx: mpsc::Sender<OutFrame>,
    data_tx: mpsc::Sender<OutFrame>,
    active_calls: Arc<Mutex<HashMap<u32, ActiveCall>>>,
    active_streams: Arc<Mutex<HashMap<u32, StreamControl>>>,
    stop: CancellationToken,
}

impl PendingMux {
    #[allow(clippy::too_many_lines)]
    pub async fn run(self, state: Arc<State>, stop: CancellationToken) {
        let Self {
            upgrade,
            caller,
            browser_owner,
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
        let (sink, mut source) = socket.split();
        let session_stop = stop.child_token();
        let (control_tx, control_rx) = mpsc::channel::<OutFrame>(32);
        let (data_tx, data_rx) = mpsc::channel::<OutFrame>(128);
        let (ping_tx, ping_rx) = mpsc::channel::<Bytes>(8);
        let writer_stop = session_stop.clone();
        let writer_revoked = caller.revoked.clone();
        let writer = state.execution.spawn(async move {
            writer_loop(
                sink,
                control_rx,
                data_rx,
                ping_rx,
                writer_stop,
                writer_revoked,
            )
            .await;
        });

        let session = Arc::new(MuxSession {
            state: state.clone(),
            caller: caller.clone(),
            browser_owner,
            lanes: MUX_LANE_LIMITS.map(|n| Arc::new(Semaphore::new(n))),
            control_tx,
            data_tx,
            active_calls: Arc::new(Mutex::new(HashMap::new())),
            active_streams: Arc::new(Mutex::new(HashMap::new())),
            stop: session_stop.clone(),
        });
        let mut pending_inputs: HashMap<u32, PendingInput> = HashMap::new();

        loop {
            let next = tokio::select! {
                biased;
                () = session_stop.cancelled() => break,
                () = caller.revoked.cancelled() => break,
                msg = source.next() => msg,
            };
            let Some(Ok(message)) = next else {
                break;
            };
            match message {
                Message::Ping(payload) => {
                    let _ = ping_tx.try_send(payload);
                }
                Message::Pong(_) => {}
                Message::Close(_) | Message::Frame(_) => break,
                Message::Text(text) => {
                    if session
                        .handle_text_frame(text.as_str(), &mut pending_inputs)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Message::Binary(raw) => {
                    if session
                        .handle_binary_frame(&raw, &mut pending_inputs)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }

        drop(pending_inputs);
        session_stop.cancel();
        {
            let streams = session
                .active_streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for ctrl in streams.values() {
                ctrl.close.cancel();
            }
        }
        {
            let calls = session
                .active_calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for call in calls.values() {
                call.cancel.cancel();
            }
        }
        let _ = writer.await;
    }
}

type AdmittedMuxCall = (Box<dyn ApiInvocation>, OperationSpec, OwnedSemaphorePermit);
type MuxAdmitError = (Option<OperationClass>, ApiError);

impl MuxSession {
    fn id_in_use(&self, mux_id: u32, pending_inputs: &HashMap<u32, PendingInput>) -> bool {
        pending_inputs.contains_key(&mux_id)
            || self
                .active_calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&mux_id)
            || self
                .active_streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&mux_id)
    }

    async fn send_reply_error(&self, class: Option<OperationClass>, mux_id: u32, error: ApiError) {
        let frame = match error {
            ApiError::Domain(bytes) => OutFrame {
                kind: MuxFrameKind::ReplyDomainError,
                mux_id,
                payload: OutPayload::Bytes(bytes),
                admission: None,
            },
            other => OutFrame {
                kind: MuxFrameKind::ReplyApiError,
                mux_id,
                payload: OutPayload::Static(crate::error::json(&other)),
                admission: None,
            },
        };
        let tx = if class == Some(OperationClass::Control) {
            &self.control_tx
        } else {
            &self.data_tx
        };
        let _ = tx.send(frame).await;
    }

    fn admit_mux_call(&self, path: &str) -> std::result::Result<AdmittedMuxCall, MuxAdmitError> {
        let op = operation(path).map_err(|e| (None, e))?;
        let owner = if op == rsi_api_protocol::caller_operation().call() {
            None
        } else {
            Some(self.browser_owner.clone())
        };
        let invocation = self
            .state
            .dispatch
            .admit_with_browser_owner(&op, self.caller.origin.clone(), owner)
            .map_err(|e| (None, e))?;
        let spec = invocation.spec().clone();
        let lane = spec.class.lane();
        let Ok(mux_permit) = self.lanes[lane].clone().try_acquire_owned() else {
            return Err((Some(spec.class), ApiError::Capacity));
        };
        Ok((invocation, spec, mux_permit))
    }

    async fn open_call(
        self: &Arc<Self>,
        mux_id: u32,
        path: &str,
        body: &[u8],
        body_is_utf8: bool,
        pending_inputs: &mut HashMap<u32, PendingInput>,
    ) -> Result<()> {
        if self.id_in_use(mux_id, pending_inputs) {
            return Err(ApiError::Invalid("duplicate mux_id".into()));
        }
        let (invocation, spec, mux_permit) = match self.admit_mux_call(path) {
            Ok(v) => v,
            Err((class, err)) => {
                self.send_reply_error(class, mux_id, err).await;
                return Ok(());
            }
        };
        if body.len() > spec.maximum_request_bytes {
            self.send_reply_error(
                Some(spec.class),
                mux_id,
                ApiError::Invalid("request exceeds registered bound".into()),
            )
            .await;
            return Ok(());
        }
        if !body_is_utf8
            && spec.encoding == rsi_api_protocol::RequestEncoding::Json
            && std::str::from_utf8(body).is_err()
        {
            self.send_reply_error(
                Some(spec.class),
                mux_id,
                ApiError::Invalid("JSON request must be valid UTF-8".into()),
            )
            .await;
            return Ok(());
        }
        let input = match invocation.input_budget().copy(body) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.send_reply_error(Some(spec.class), mux_id, err).await;
                return Ok(());
            }
        };
        self.spawn_dispatched(mux_id, invocation, &spec, input, mux_permit);
        Ok(())
    }

    async fn begin_call(
        self: &Arc<Self>,
        mux_id: u32,
        path: &str,
        declared: Option<usize>,
        initial_body: &[u8],
        pending_inputs: &mut HashMap<u32, PendingInput>,
    ) -> Result<()> {
        if self.id_in_use(mux_id, pending_inputs) {
            return Err(ApiError::Invalid("duplicate mux_id".into()));
        }
        let (invocation, spec, mux_permit) = match self.admit_mux_call(path) {
            Ok(v) => v,
            Err((class, err)) => {
                self.send_reply_error(class, mux_id, err).await;
                return Ok(());
            }
        };
        if declared.is_some_and(|n| n > spec.maximum_request_bytes) {
            self.send_reply_error(
                Some(spec.class),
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
                self.send_reply_error(Some(spec.class), mux_id, err).await;
                return Ok(());
            }
        };
        if !initial_body.is_empty()
            && let Err(err) = accumulator.append(initial_body)
        {
            self.send_reply_error(Some(spec.class), mux_id, err).await;
            return Ok(());
        }
        pending_inputs.insert(
            mux_id,
            PendingInput {
                invocation,
                spec,
                accumulator,
                declared,
                mux_permit,
            },
        );
        Ok(())
    }

    async fn finish_call(
        self: &Arc<Self>,
        mux_id: u32,
        pending_inputs: &mut HashMap<u32, PendingInput>,
    ) -> Result<()> {
        let Some(pending) = pending_inputs.remove(&mux_id) else {
            return Ok(());
        };
        let input = match pending.accumulator.finish_compact() {
            Ok(bytes) => bytes,
            Err(err) => {
                self.send_reply_error(Some(pending.spec.class), mux_id, err)
                    .await;
                return Ok(());
            }
        };
        if pending.declared.is_some_and(|d| d != input.len()) {
            self.send_reply_error(
                Some(pending.spec.class),
                mux_id,
                ApiError::Invalid("incomplete mux request body".into()),
            )
            .await;
            return Ok(());
        }
        self.spawn_dispatched(
            mux_id,
            pending.invocation,
            &pending.spec,
            input,
            pending.mux_permit,
        );
        Ok(())
    }

    async fn abort_pending(
        &self,
        mux_id: u32,
        pending_inputs: &mut HashMap<u32, PendingInput>,
    ) -> Result<()> {
        if pending_inputs.remove(&mux_id).is_some() {
            let _ = self
                .control_tx
                .send(OutFrame {
                    kind: MuxFrameKind::PendingAborted,
                    mux_id,
                    payload: OutPayload::Empty,
                    admission: None,
                })
                .await;
        } else if let Some(active) = self
            .active_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&mux_id)
        {
            active.cancel.cancel();
        }
        Ok(())
    }

    fn grant_credit(&self, mux_id: u32, json: &[u8]) -> Result<()> {
        let header: MuxCreditHeader = serde_json::from_slice(json)
            .map_err(|_| ApiError::Invalid("invalid GrantCredit header".into()))?;
        if header.credits == 0 {
            return Err(ApiError::Invalid(
                "GrantCredit requires positive credits".into(),
            ));
        }
        let stream = self
            .active_streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&mux_id)
            .map(|s| (s.available.clone(), s.credits.clone()));
        if let Some((available, notify)) = stream {
            let updated =
                available.fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    current
                        .checked_add(header.credits)
                        .filter(|&next| next <= MUX_MAX_STREAM_CREDITS)
                });
            if updated.is_err() {
                return Err(ApiError::Invalid("stream credit window overflow".into()));
            }
            notify.notify_one();
        }
        Ok(())
    }

    fn close_stream(&self, mux_id: u32) {
        let stream = self
            .active_streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&mux_id);
        if let Some(ctrl) = stream {
            ctrl.close.cancel();
        }
    }

    async fn handle_text_frame(
        self: &Arc<Self>,
        text: &str,
        pending_inputs: &mut HashMap<u32, PendingInput>,
    ) -> Result<()> {
        match decode_mux_client_text_frame(text)? {
            MuxClientTextFrame::OpenCall { mux_id, path, body } => {
                self.open_call(mux_id, path, body.as_bytes(), true, pending_inputs)
                    .await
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
                    pending_inputs,
                )
                .await
            }
            MuxClientTextFrame::CallFinish { mux_id } => {
                self.finish_call(mux_id, pending_inputs).await
            }
            MuxClientTextFrame::AbortPending { mux_id } => {
                self.abort_pending(mux_id, pending_inputs).await
            }
            MuxClientTextFrame::GrantCredit { mux_id, json } => {
                self.grant_credit(mux_id, json.as_bytes())
            }
            MuxClientTextFrame::CloseStream { mux_id } => {
                self.close_stream(mux_id);
                Ok(())
            }
        }
    }

    async fn handle_binary_frame(
        self: &Arc<Self>,
        raw: &[u8],
        pending_inputs: &mut HashMap<u32, PendingInput>,
    ) -> Result<()> {
        let frame = decode_mux_frame(raw)?;
        match frame.kind {
            MuxFrameKind::OpenCall => {
                let Ok(header) = serde_json::from_slice::<MuxCallHeader>(frame.json) else {
                    self.send_reply_error(
                        None,
                        frame.mux_id,
                        ApiError::Invalid("invalid mux call header".into()),
                    )
                    .await;
                    return Ok(());
                };
                self.open_call(
                    frame.mux_id,
                    &header.path,
                    frame.binary,
                    false,
                    pending_inputs,
                )
                .await
            }
            MuxFrameKind::BeginCall => {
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
                    pending_inputs,
                )
                .await
            }
            MuxFrameKind::CallData => {
                if !frame.json.is_empty() {
                    return Err(ApiError::Invalid("CallData carries no JSON".into()));
                }
                let Some(entry) = pending_inputs.get_mut(&frame.mux_id) else {
                    return Ok(());
                };
                if let Err(err) = entry.accumulator.append(frame.binary) {
                    let removed = pending_inputs.remove(&frame.mux_id).expect("checked");
                    self.send_reply_error(Some(removed.spec.class), frame.mux_id, err)
                        .await;
                }
                Ok(())
            }
            MuxFrameKind::CallFinish => {
                if !frame.json.is_empty() || !frame.binary.is_empty() {
                    return Err(ApiError::Invalid("CallFinish carries no payload".into()));
                }
                self.finish_call(frame.mux_id, pending_inputs).await
            }
            MuxFrameKind::AbortPending => self.abort_pending(frame.mux_id, pending_inputs).await,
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

    #[allow(clippy::too_many_lines)]
    fn spawn_dispatched(
        self: &Arc<Self>,
        mux_id: u32,
        invocation: Box<dyn ApiInvocation>,
        spec: &OperationSpec,
        input: RetainedBytes,
        mux_permit: OwnedSemaphorePermit,
    ) {
        let cancel = CancellationToken::new();
        self.active_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                mux_id,
                ActiveCall {
                    cancel: cancel.clone(),
                },
            );
        let session = self.clone();
        let mutation = spec.effect == OperationEffect::Mutation;
        let op_class = spec.class;
        let is_control = op_class == OperationClass::Control;
        drop(self.state.execution.spawn(async move {
            let admission = invocation.retain_admission();
            let retiring = invocation.retiring();
            let tx = if is_control {
                session.control_tx.clone()
            } else {
                session.data_tx.clone()
            };
            let future = invocation.invoke(input);
            let output = if mutation {
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    res = &mut future => Some(res),
                    () = cancel.cancelled() => {
                        let _ = future.await;
                        None
                    }
                    () = session.stop.cancelled() => {
                        let _ = future.await;
                        None
                    }
                }
            } else {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => None,
                    () = session.stop.cancelled() => None,
                    () = session.caller.revoked.cancelled() => Some(Err(ApiError::Unauthorized)),
                    res = future => Some(res),
                }
            };
            session
                .active_calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&mux_id);
            let Some(output) = output else {
                drop(mux_permit);
                return;
            };
            match output {
                Ok(ApiOutput::Reply(message)) => {
                    drop(mux_permit);
                    let _ = tx
                        .send(OutFrame {
                            kind: MuxFrameKind::ReplyOk,
                            mux_id,
                            payload: OutPayload::Message(message),
                            admission: Some(admission),
                        })
                        .await;
                }
                Ok(ApiOutput::Stream(mut stream)) => {
                    let credits = Arc::new(Notify::new());
                    let available = Arc::new(AtomicU32::new(MUX_STREAM_INITIAL_CREDITS));
                    let close = CancellationToken::new();
                    session
                        .active_streams
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(
                            mux_id,
                            StreamControl {
                                credits: credits.clone(),
                                available: available.clone(),
                                close: close.clone(),
                            },
                        );
                    if tx
                        .send(OutFrame {
                            kind: MuxFrameKind::StreamReady,
                            mux_id,
                            payload: OutPayload::Empty,
                            admission: Some(admission.clone()),
                        })
                        .await
                        .is_ok()
                    {
                        loop {
                            loop {
                                let waiter = credits.notified();
                                tokio::pin!(waiter);
                                waiter.as_mut().enable();
                                if available
                                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
                                        (c > 0).then(|| c - 1)
                                    })
                                    .is_ok()
                                {
                                    break;
                                }
                                tokio::select! {
                                    biased;
                                    () = close.cancelled() => {
                                        cleanup_stream(&session, mux_id, mux_permit);
                                        return;
                                    }
                                    () = session.stop.cancelled() => {
                                        cleanup_stream(&session, mux_id, mux_permit);
                                        return;
                                    }
                                    () = retiring.cancelled() => {
                                        let _ = tx.send(OutFrame {
                                            kind: MuxFrameKind::StreamApiError,
                                            mux_id,
                                            payload: OutPayload::Static(crate::error::json(&ApiError::ShuttingDown)),
                                            admission: Some(admission.clone()),
                                        }).await;
                                        let _ = tx.send(OutFrame {
                                            kind: MuxFrameKind::StreamEnd,
                                            mux_id,
                                            payload: OutPayload::Empty,
                                            admission: Some(admission),
                                        }).await;
                                        cleanup_stream(&session, mux_id, mux_permit);
                                        return;
                                    }
                                    () = session.caller.revoked.cancelled() => {
                                        let _ = tx.send(OutFrame {
                                            kind: MuxFrameKind::StreamApiError,
                                            mux_id,
                                            payload: OutPayload::Static(crate::error::json(&ApiError::Unauthorized)),
                                            admission: Some(admission.clone()),
                                        }).await;
                                        let _ = tx.send(OutFrame {
                                            kind: MuxFrameKind::StreamEnd,
                                            mux_id,
                                            payload: OutPayload::Empty,
                                            admission: Some(admission),
                                        }).await;
                                        cleanup_stream(&session, mux_id, mux_permit);
                                        return;
                                    }
                                    () = waiter => {}
                                }
                            }
                            let item = tokio::select! {
                                biased;
                                () = close.cancelled() => {
                                    cleanup_stream(&session, mux_id, mux_permit);
                                    return;
                                }
                                () = session.stop.cancelled() => {
                                    cleanup_stream(&session, mux_id, mux_permit);
                                    return;
                                }
                                () = session.caller.revoked.cancelled() => Some(Err(ApiError::Unauthorized)),
                                next = stream.next() => next,
                            };
                            match item {
                                Some(Ok(message)) => {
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
                                        break;
                                    }
                                }
                                Some(Err(ApiError::Domain(bytes))) => {
                                    let _ = tx
                                        .send(OutFrame {
                                            kind: MuxFrameKind::StreamDomainError,
                                            mux_id,
                                            payload: OutPayload::Bytes(bytes),
                                            admission: Some(admission.clone()),
                                        })
                                        .await;
                                    let _ = tx
                                        .send(OutFrame {
                                            kind: MuxFrameKind::StreamEnd,
                                            mux_id,
                                            payload: OutPayload::Empty,
                                            admission: Some(admission),
                                        })
                                        .await;
                                    break;
                                }
                                Some(Err(err)) => {
                                    let _ = tx
                                        .send(OutFrame {
                                            kind: MuxFrameKind::StreamApiError,
                                            mux_id,
                                            payload: OutPayload::Static(crate::error::json(&err)),
                                            admission: Some(admission.clone()),
                                        })
                                        .await;
                                    let _ = tx
                                        .send(OutFrame {
                                            kind: MuxFrameKind::StreamEnd,
                                            mux_id,
                                            payload: OutPayload::Empty,
                                            admission: Some(admission),
                                        })
                                        .await;
                                    break;
                                }
                                None => {
                                    let _ = tx
                                        .send(OutFrame {
                                            kind: MuxFrameKind::StreamEnd,
                                            mux_id,
                                            payload: OutPayload::Empty,
                                            admission: Some(admission),
                                        })
                                        .await;
                                    break;
                                }
                            }
                        }
                    }
                    cleanup_stream(&session, mux_id, mux_permit);
                }
                Err(err) => {
                    drop(mux_permit);
                    session.send_reply_error(Some(op_class), mux_id, err).await;
                }
            }
        }));
    }
}

fn cleanup_stream(session: &MuxSession, mux_id: u32, mux_permit: OwnedSemaphorePermit) {
    session
        .active_streams
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&mux_id);
    drop(mux_permit);
}

async fn feed_small_frame(
    sink: &mut futures_util::stream::SplitSink<Socket, Message>,
    frame: OutFrame,
    retained: &mut Vec<ApiAdmission>,
) -> Result<usize> {
    let (json, binary) = frame.parts();
    debug_assert!(json.len() <= MUX_CHUNK_BYTES && binary.len() <= MUX_CHUNK_BYTES);
    let json_str = std::str::from_utf8(json)
        .map_err(|_| ApiError::Invalid("mux JSON slice must be valid UTF-8".into()))?;
    let bin_len =
        u32::try_from(binary.len()).map_err(|_| ApiError::Invalid("mux binary exceeds u32".into()))?;
    let text = encode_mux_text_frame(frame.kind, frame.mux_id, json_str, bin_len)?;
    let mut len = text.len();
    sink.feed(Message::Text(text.into()))
        .await
        .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
    if !binary.is_empty() {
        let raw = encode_mux_binary_chunk(frame.mux_id, binary)?;
        len = len.saturating_add(raw.len());
        sink.feed(Message::Binary(raw.into()))
            .await
            .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
    }
    if let Some(admission) = frame.admission {
        retained.push(admission);
    }
    Ok(len)
}

async fn drain_priority_control(
    sink: &mut futures_util::stream::SplitSink<Socket, Message>,
    control_rx: &mut mpsc::Receiver<OutFrame>,
    ping_rx: &mut mpsc::Receiver<Bytes>,
    retained: &mut Vec<ApiAdmission>,
) -> Result<()> {
    let mut fed = false;
    while let Ok(pong) = ping_rx.try_recv() {
        sink.feed(Message::Pong(pong))
            .await
            .map_err(|_| ApiError::Invalid("mux pong write failed".into()))?;
        fed = true;
    }
    while let Ok(ctrl) = control_rx.try_recv() {
        feed_control_frame(sink, ctrl, retained).await?;
        fed = true;
    }
    if fed {
        sink.flush()
            .await
            .map_err(|_| ApiError::Invalid("mux control flush failed".into()))?;
    }
    Ok(())
}

async fn feed_control_frame(
    sink: &mut futures_util::stream::SplitSink<Socket, Message>,
    frame: OutFrame,
    retained: &mut Vec<ApiAdmission>,
) -> Result<()> {
    let (json, binary) = frame.parts();
    let json_str = std::str::from_utf8(json)
        .map_err(|_| ApiError::Invalid("mux control JSON must be valid UTF-8".into()))?;
    let bin_len =
        u32::try_from(binary.len()).map_err(|_| ApiError::Invalid("mux binary exceeds u32".into()))?;
    if json_str.len() <= MUX_CHUNK_BYTES {
        let text = encode_mux_text_frame(frame.kind, frame.mux_id, json_str, bin_len)?;
        sink.feed(Message::Text(text.into()))
            .await
            .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
    } else {
        let chunks = split_utf8_chunks(json_str, MUX_CHUNK_BYTES);
        let last = chunks.len() - 1;
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let text = if idx == 0 {
                encode_mux_text_begin(frame.kind, frame.mux_id, bin_len, chunk)?
            } else if idx == last {
                encode_mux_text_end(frame.mux_id, chunk)?
            } else {
                encode_mux_text_more(frame.mux_id, chunk)?
            };
            sink.feed(Message::Text(text.into()))
                .await
                .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
        }
    }
    for chunk in binary.chunks(MUX_CHUNK_BYTES) {
        let raw = encode_mux_binary_chunk(frame.mux_id, chunk)?;
        sink.feed(Message::Binary(raw.into()))
            .await
            .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
    }
    if let Some(admission) = frame.admission {
        retained.push(admission);
    }
    Ok(())
}

async fn send_chunked_data_frame(
    sink: &mut futures_util::stream::SplitSink<Socket, Message>,
    frame: OutFrame,
    control_rx: &mut mpsc::Receiver<OutFrame>,
    ping_rx: &mut mpsc::Receiver<Bytes>,
    retained: &mut Vec<ApiAdmission>,
) -> Result<()> {
    let (json, binary) = frame.parts();
    let json_str = std::str::from_utf8(json)
        .map_err(|_| ApiError::Invalid("mux JSON must be valid UTF-8".into()))?;
    let bin_len =
        u32::try_from(binary.len()).map_err(|_| ApiError::Invalid("mux binary exceeds u32".into()))?;
    let mut buffered_bytes = 0usize;
    if json_str.len() <= MUX_CHUNK_BYTES {
        let text = encode_mux_text_frame(frame.kind, frame.mux_id, json_str, bin_len)?;
        buffered_bytes = buffered_bytes.saturating_add(text.len());
        sink.feed(Message::Text(text.into()))
            .await
            .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
    } else {
        let chunks = split_utf8_chunks(json_str, MUX_CHUNK_BYTES);
        let last = chunks.len() - 1;
        for (idx, chunk) in chunks.into_iter().enumerate() {
            if idx > 0
                && (!control_rx.is_empty()
                    || !ping_rx.is_empty()
                    || buffered_bytes >= MUX_SCRATCH_BYTES)
            {
                sink.flush()
                    .await
                    .map_err(|_| ApiError::Invalid("mux flush failed".into()))?;
                buffered_bytes = 0;
                drain_priority_control(sink, control_rx, ping_rx, retained).await?;
            }
            let text = if idx == 0 {
                encode_mux_text_begin(frame.kind, frame.mux_id, bin_len, chunk)?
            } else if idx == last {
                encode_mux_text_end(frame.mux_id, chunk)?
            } else {
                encode_mux_text_more(frame.mux_id, chunk)?
            };
            buffered_bytes = buffered_bytes.saturating_add(text.len());
            sink.feed(Message::Text(text.into()))
                .await
                .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
        }
    }
    for chunk in binary.chunks(MUX_CHUNK_BYTES) {
        if buffered_bytes > 0
            && (!control_rx.is_empty()
                || !ping_rx.is_empty()
                || buffered_bytes >= MUX_SCRATCH_BYTES)
        {
            sink.flush()
                .await
                .map_err(|_| ApiError::Invalid("mux flush failed".into()))?;
            buffered_bytes = 0;
            drain_priority_control(sink, control_rx, ping_rx, retained).await?;
        }
        let raw = encode_mux_binary_chunk(frame.mux_id, chunk)?;
        buffered_bytes = buffered_bytes.saturating_add(raw.len());
        sink.feed(Message::Binary(raw.into()))
            .await
            .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
    }
    sink.flush()
        .await
        .map_err(|_| ApiError::Invalid("mux flush failed".into()))?;
    if let Some(admission) = frame.admission {
        retained.push(admission);
    }
    retained.clear();
    Ok(())
}

fn is_small_coalesceable(frame: &OutFrame) -> bool {
    let (json, binary) = frame.parts();
    json.len() <= MUX_CHUNK_BYTES && binary.len() <= MUX_CHUNK_BYTES
}

struct StopOnDrop(CancellationToken);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

async fn writer_loop(
    mut sink: futures_util::stream::SplitSink<Socket, Message>,
    mut control_rx: mpsc::Receiver<OutFrame>,
    mut data_rx: mpsc::Receiver<OutFrame>,
    mut ping_rx: mpsc::Receiver<Bytes>,
    stop: CancellationToken,
    revoked: CancellationToken,
) {
    let _stop_on_exit = StopOnDrop(stop.clone());
    let mut retained = Vec::new();
    loop {
        if drain_priority_control(&mut sink, &mut control_rx, &mut ping_rx, &mut retained)
            .await
            .is_err()
        {
            return;
        }
        retained.clear();
        tokio::select! {
            biased;
            () = stop.cancelled() => break,
            () = revoked.cancelled() => break,
            Some(pong) = ping_rx.recv() => {
                if sink.send(Message::Pong(pong)).await.is_err() {
                    return;
                }
            }
            Some(ctrl) = control_rx.recv() => {
                if feed_control_frame(&mut sink, ctrl, &mut retained).await.is_err() {
                    return;
                }
                while let Ok(more) = control_rx.try_recv() {
                    if feed_control_frame(&mut sink, more, &mut retained).await.is_err() {
                        return;
                    }
                }
                if sink.flush().await.is_err() {
                    return;
                }
                retained.clear();
            }
            Some(first) = data_rx.recv() => {
                if !is_small_coalesceable(&first) {
                    if send_chunked_data_frame(
                        &mut sink,
                        first,
                        &mut control_rx,
                        &mut ping_rx,
                        &mut retained,
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }
                    continue;
                }
                let Ok(mut batch_bytes) = feed_small_frame(&mut sink, first, &mut retained).await else {
                    return;
                };
                // Coalesce only immediately ready small frames up to 64 KiB; flush immediately with 0ms sleep.
                while batch_bytes < MUX_COALESCE_BYTES && control_rx.is_empty() {
                    let Ok(next) = data_rx.try_recv() else { break };
                    if !is_small_coalesceable(&next) {
                        if sink.flush().await.is_err() {
                            return;
                        }
                        retained.clear();
                        if send_chunked_data_frame(
                            &mut sink,
                            next,
                            &mut control_rx,
                            &mut ping_rx,
                            &mut retained,
                        )
                        .await
                        .is_err()
                        {
                            return;
                        }
                        break;
                    }
                    let Ok(len) = feed_small_frame(&mut sink, next, &mut retained).await else {
                        return;
                    };
                    batch_bytes = batch_bytes.saturating_add(len);
                }
                if sink.flush().await.is_err() {
                    return;
                }
                retained.clear();
            }
            else => break,
        }
    }
    let _ = sink.close().await;
}
