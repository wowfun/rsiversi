//! Multiplexed `/api/v2/mux` WebSocket transport over loopback HTTP/1.1 and production TLS.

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
        MUX_COALESCE_BYTES, MUX_COALESCE_WINDOW_MS, MUX_MAX_STREAM_CREDITS,
        MUX_STREAM_INITIAL_CREDITS, MuxBeginHeader, MuxCallHeader, MuxCreditHeader, MuxFrameKind,
        MuxPreface, decode_mux_frame, encode_mux_frame,
    },
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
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
    fn encode(&self) -> Result<Bytes> {
        let (json, binary): (&[u8], &[u8]) = match &self.payload {
            OutPayload::Empty => (&[], &[]),
            OutPayload::Message(msg) => (
                msg.json.as_bytes(),
                msg.binary.as_ref().map_or(&[], RetainedBytes::as_bytes),
            ),
            OutPayload::Bytes(bytes) => (bytes.as_bytes(), &[]),
            OutPayload::Static(bytes) => (bytes.as_ref(), &[]),
        };
        encode_mux_frame(self.kind, self.mux_id, json, binary).map(Bytes::from)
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

struct ActiveCounterGuard(Arc<AtomicUsize>);
impl Drop for ActiveCounterGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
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
    active_non_control: Arc<AtomicUsize>,
    stop: CancellationToken,
}

impl PendingMux {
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
            .write_buffer_size(0)
            .max_write_buffer_size(2 * MUX_COALESCE_BYTES)
            .max_message_size(Some(MAXIMUM_API_BYTES + 4096))
            .max_frame_size(Some(MAXIMUM_API_BYTES + 4096))
            .accept_unmasked_frames(false);
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config))
                .await;
        let (sink, mut source) = socket.split();
        let session_stop = stop.child_token();
        let (control_tx, control_rx) = mpsc::channel::<OutFrame>(32);
        let (data_tx, data_rx) = mpsc::channel::<OutFrame>(128);
        let (ping_tx, ping_rx) = mpsc::channel::<Bytes>(8);
        let active_non_control = Arc::new(AtomicUsize::new(0));
        let writer_stop = session_stop.clone();
        let writer_revoked = caller.revoked.clone();
        let writer_active = active_non_control.clone();
        let writer = state.execution.spawn(async move {
            writer_loop(
                sink,
                control_rx,
                data_rx,
                ping_rx,
                writer_active,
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
            active_non_control,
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
                Message::Close(_) => break,
                Message::Binary(raw) => {
                    if session
                        .handle_frame(&raw, &mut pending_inputs)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Message::Text(_) | Message::Frame(_) => break,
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

    async fn admit_mux_call(
        &self,
        path: &str,
    ) -> std::result::Result<
        (Box<dyn ApiInvocation>, OperationSpec, OwnedSemaphorePermit),
        (Option<OperationClass>, ApiError),
    > {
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

    async fn handle_frame(
        self: &Arc<Self>,
        raw: &[u8],
        pending_inputs: &mut HashMap<u32, PendingInput>,
    ) -> Result<()> {
        let frame = decode_mux_frame(raw)?;
        match frame.kind {
            MuxFrameKind::OpenCall => {
                if self.id_in_use(frame.mux_id, pending_inputs) {
                    return Err(ApiError::Invalid("duplicate mux_id".into()));
                }
                let header: MuxCallHeader = match serde_json::from_slice(frame.json) {
                    Ok(h) => h,
                    Err(_) => {
                        self.send_reply_error(
                            None,
                            frame.mux_id,
                            ApiError::Invalid("invalid mux call header".into()),
                        )
                        .await;
                        return Ok(());
                    }
                };
                let (invocation, spec, mux_permit) = match self.admit_mux_call(&header.path).await {
                    Ok(v) => v,
                    Err((class, err)) => {
                        self.send_reply_error(class, frame.mux_id, err).await;
                        return Ok(());
                    }
                };
                if frame.binary.len() > spec.maximum_request_bytes {
                    self.send_reply_error(
                        Some(spec.class),
                        frame.mux_id,
                        ApiError::Invalid("request exceeds registered bound".into()),
                    )
                    .await;
                    return Ok(());
                }
                if spec.encoding == rsi_api_protocol::RequestEncoding::Json
                    && std::str::from_utf8(frame.binary).is_err()
                {
                    self.send_reply_error(
                        Some(spec.class),
                        frame.mux_id,
                        ApiError::Invalid("JSON request must be valid UTF-8".into()),
                    )
                    .await;
                    return Ok(());
                }
                let input = match invocation.input_budget().copy(frame.binary) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        self.send_reply_error(Some(spec.class), frame.mux_id, err)
                            .await;
                        return Ok(());
                    }
                };
                self.spawn_dispatched(frame.mux_id, invocation, spec, input, mux_permit);
                Ok(())
            }
            MuxFrameKind::BeginCall => {
                if self.id_in_use(frame.mux_id, pending_inputs) {
                    return Err(ApiError::Invalid("duplicate mux_id".into()));
                }
                let header: MuxBeginHeader = match serde_json::from_slice(frame.json) {
                    Ok(h) => h,
                    Err(_) => {
                        self.send_reply_error(
                            None,
                            frame.mux_id,
                            ApiError::Invalid("invalid mux begin header".into()),
                        )
                        .await;
                        return Ok(());
                    }
                };
                let (invocation, spec, mux_permit) = match self.admit_mux_call(&header.path).await {
                    Ok(v) => v,
                    Err((class, err)) => {
                        self.send_reply_error(class, frame.mux_id, err).await;
                        return Ok(());
                    }
                };
                let declared = header.content_length.map(|n| n as usize);
                if declared.is_some_and(|n| n > spec.maximum_request_bytes) {
                    self.send_reply_error(
                        Some(spec.class),
                        frame.mux_id,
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
                        self.send_reply_error(Some(spec.class), frame.mux_id, err)
                            .await;
                        return Ok(());
                    }
                };
                if !frame.binary.is_empty()
                    && let Err(err) = accumulator.append(frame.binary)
                {
                    self.send_reply_error(Some(spec.class), frame.mux_id, err)
                        .await;
                    return Ok(());
                }
                pending_inputs.insert(
                    frame.mux_id,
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
                let Some(pending) = pending_inputs.remove(&frame.mux_id) else {
                    return Ok(());
                };
                let input = match pending.accumulator.finish_compact() {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        self.send_reply_error(Some(pending.spec.class), frame.mux_id, err)
                            .await;
                        return Ok(());
                    }
                };
                if pending.declared.is_some_and(|d| d != input.len()) {
                    self.send_reply_error(
                        Some(pending.spec.class),
                        frame.mux_id,
                        ApiError::Invalid("incomplete mux request body".into()),
                    )
                    .await;
                    return Ok(());
                }
                self.spawn_dispatched(
                    frame.mux_id,
                    pending.invocation,
                    pending.spec,
                    input,
                    pending.mux_permit,
                );
                Ok(())
            }
            MuxFrameKind::AbortPending => {
                if pending_inputs.remove(&frame.mux_id).is_some() {
                    let _ = self
                        .control_tx
                        .send(OutFrame {
                            kind: MuxFrameKind::PendingAborted,
                            mux_id: frame.mux_id,
                            payload: OutPayload::Empty,
                            admission: None,
                        })
                        .await;
                } else if let Some(active) = self
                    .active_calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&frame.mux_id)
                {
                    active.cancel.cancel();
                }
                Ok(())
            }
            MuxFrameKind::GrantCredit => {
                let header: MuxCreditHeader = serde_json::from_slice(frame.json)
                    .map_err(|_| ApiError::Invalid("invalid GrantCredit header".into()))?;
                if header.credits == 0 || !frame.binary.is_empty() {
                    return Err(ApiError::Invalid("GrantCredit requires positive credits".into()));
                }
                let stream = self
                    .active_streams
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&frame.mux_id)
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
            MuxFrameKind::CloseStream => {
                if let Some(ctrl) = self
                    .active_streams
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&frame.mux_id)
                {
                    ctrl.close.cancel();
                }
                Ok(())
            }
            _ => Err(ApiError::Invalid("server frame sent by client".into())),
        }
    }

    fn spawn_dispatched(
        self: &Arc<Self>,
        mux_id: u32,
        invocation: Box<dyn ApiInvocation>,
        spec: OperationSpec,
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
        let non_control_guard = if spec.class != OperationClass::Control {
            self.active_non_control.fetch_add(1, Ordering::AcqRel);
            Some(ActiveCounterGuard(self.active_non_control.clone()))
        } else {
            None
        };
        drop(self.state.execution.spawn(async move {
            let _non_control = non_control_guard;
            let admission = invocation.retain_admission();
            let mutation = spec.effect == OperationEffect::Mutation;
            let is_control = spec.class == OperationClass::Control;
            let tx = if is_control {
                session.control_tx.clone()
            } else {
                session.data_tx.clone()
            };
            let future = invocation.invoke(input);
            let detached = AtomicBool::new(false);
            let output = if mutation {
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    res = &mut future => Some(res),
                    () = cancel.cancelled() => {
                        detached.store(true, Ordering::Release);
                        let _ = future.await;
                        None
                    }
                    () = session.stop.cancelled() => {
                        detached.store(true, Ordering::Release);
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
            if detached.load(Ordering::Acquire) {
                drop(mux_permit);
                return;
            }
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
                    session.send_reply_error(Some(spec.class), mux_id, err).await;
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

async fn feed_frame(
    sink: &mut futures_util::stream::SplitSink<Socket, Message>,
    frame: OutFrame,
    retained: &mut Vec<ApiAdmission>,
) -> Result<usize> {
    let bytes = frame.encode()?;
    let len = bytes.len();
    if let Some(admission) = frame.admission {
        retained.push(admission);
    }
    sink.feed(Message::Binary(bytes))
        .await
        .map_err(|_| ApiError::Invalid("mux write failed".into()))?;
    Ok(len)
}

async fn writer_loop(
    mut sink: futures_util::stream::SplitSink<Socket, Message>,
    mut control_rx: mpsc::Receiver<OutFrame>,
    mut data_rx: mpsc::Receiver<OutFrame>,
    mut ping_rx: mpsc::Receiver<Bytes>,
    active_non_control: Arc<AtomicUsize>,
    stop: CancellationToken,
    revoked: CancellationToken,
) {
    let mut retained = Vec::new();
    loop {
        while let Ok(ctrl) = control_rx.try_recv() {
            if feed_frame(&mut sink, ctrl, &mut retained).await.is_err() {
                return;
            }
        }
        if !retained.is_empty() {
            if sink.flush().await.is_err() {
                return;
            }
            retained.clear();
        }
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
                if feed_frame(&mut sink, ctrl, &mut retained).await.is_err() {
                    return;
                }
                while let Ok(more) = control_rx.try_recv() {
                    if feed_frame(&mut sink, more, &mut retained).await.is_err() {
                        return;
                    }
                }
                if sink.flush().await.is_err() {
                    return;
                }
                retained.clear();
            }
            Some(first) = data_rx.recv() => {
                let Ok(mut batch_bytes) = feed_frame(&mut sink, first, &mut retained).await else {
                    return;
                };
                while batch_bytes < MUX_COALESCE_BYTES && control_rx.is_empty() {
                    let Ok(next) = data_rx.try_recv() else { break };
                    let Ok(len) = feed_frame(&mut sink, next, &mut retained).await else {
                        return;
                    };
                    batch_bytes = batch_bytes.saturating_add(len);
                }
                if batch_bytes < MUX_COALESCE_BYTES
                    && control_rx.is_empty()
                    && active_non_control.load(Ordering::Relaxed) > 1
                {
                    let sleep = tokio::time::sleep(Duration::from_millis(MUX_COALESCE_WINDOW_MS));
                    tokio::pin!(sleep);
                    while batch_bytes < MUX_COALESCE_BYTES {
                        tokio::select! {
                            biased;
                            () = stop.cancelled() => return,
                            () = revoked.cancelled() => return,
                            Some(ctrl) = control_rx.recv() => {
                                if feed_frame(&mut sink, ctrl, &mut retained).await.is_err() {
                                    return;
                                }
                                break;
                            }
                            Some(next) = data_rx.recv() => {
                                let Ok(len) = feed_frame(&mut sink, next, &mut retained).await else {
                                    return;
                                };
                                batch_bytes = batch_bytes.saturating_add(len);
                                if data_rx.is_empty() {
                                    break;
                                }
                            }
                            () = &mut sleep => break,
                        }
                    }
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
