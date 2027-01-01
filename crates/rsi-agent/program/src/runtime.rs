use crate::ProgramError;
use async_trait::async_trait;
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use rsi_agent_turn_protocol::ProgramToolDispatcher;
use rsi_jobs::{
    JobControl, JobOutputRead, JobProducer, JobRequest, JobStatus, JobStream, JobTerminal,
    JobsError,
};
use rsi_process::{
    DuplexInput, DuplexOutput, DuplexProcess, DuplexProcessSpec, ManagedDuplexProcess,
};
use rsi_tools_protocol::{ToolDefinition, ToolResult};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::sync::Arc;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub const MAXIMUM_FRAME: usize = 1024 * 1024;
use rsi_agent_session_protocol::{
    MAXIMUM_PROGRAM_OUTSTANDING_CALLS, MAXIMUM_PROGRAM_RESULT_BYTES as MAXIMUM_RESULT,
};

#[derive(Debug)]
pub(crate) struct Outcome {
    result: Result<Arc<Value>, ProgramError>,
    cancelled: bool,
    stderr: Option<rsi_process::ProcessRead>,
}

type CompletionSender = watch::Sender<Option<Outcome>>;
type OutcomeReceiver = watch::Receiver<Option<Outcome>>;
type Scope = (
    Arc<rsi_agent_turn_protocol::ProgramScope>,
    rsi_sandbox::EnforcementStamp,
);

#[derive(Debug)]
pub(crate) struct Launch {
    pub request: Request,
    pub control: Arc<Control>,
    pub spec: DuplexProcessSpec<rsi_tools_protocol::ToolProcess>,
    pub completion: CompletionSender,
}

#[derive(Debug)]
pub(crate) struct Request {
    pub scope: Option<Scope>,
    pub script: String,
    pub maximum_subcalls: u64,
    pub definitions: Arc<[ToolDefinition]>,
    pub rpc: Arc<dyn ProgramToolDispatcher>,
}
#[derive(Debug)]
pub(crate) struct Producer {
    pub process: Arc<dyn DuplexProcess>,
    pub tasks: tokio_util::task::TaskTracker,
}
#[async_trait::async_trait]
impl JobProducer for Producer {
    async fn start(&self, request: JobRequest) -> rsi_jobs::Result<Arc<dyn JobControl>> {
        let Launch {
            request,
            control,
            spec,
            completion,
        } = request
            .downcast::<Launch>()
            .ok_or_else(|| JobsError::InvalidInput("wrong program producer request".into()))?;
        let owner = ExecutionGuard::new(
            Execution {
                rpc_cancel: control.cancel.child_token(),
                control: control.clone(),
                spawning: None,
                process: None,
                calls: FuturesUnordered::new(),
                completion,
            },
            self.tasks.clone(),
        );
        let provider = self.process.clone();
        let launch = contain(async move {
            rsi_tools_protocol::ToolProcess::spawn_duplex(spec, provider.as_ref())
                .await
                .map_err(ProgramError::from)
        });
        self.tasks.spawn(owner.run(request, launch.boxed()));
        Ok(control)
    }
}
#[derive(Debug)]
pub(crate) struct Control {
    pub start: CancellationToken,
    pub cancel: CancellationToken,
    pub outcome: OutcomeReceiver,
}
impl Control {
    pub fn channel(cancel: CancellationToken) -> (Arc<Self>, CompletionSender) {
        let (completion, outcome) = watch::channel(None);
        let control = Arc::new(Self {
            start: CancellationToken::new(),
            cancel,
            outcome,
        });
        (control, completion)
    }
    pub fn stderr_end(&self) -> u64 {
        self.outcome
            .borrow()
            .as_ref()
            .and_then(|o| o.stderr.as_ref())
            .map_or(0, |r| r.next_offset)
    }
}
#[async_trait]
impl JobControl for Control {
    fn read(&self, stream: JobStream, offset: u64) -> rsi_jobs::Result<JobOutputRead> {
        let outcome = self.outcome.borrow();
        let Some(output) = outcome
            .as_ref()
            .and_then(|o| o.stderr.as_ref())
            .filter(|_| stream == JobStream::Stderr)
        else {
            return Ok(JobOutputRead {
                full_output: None,
                bytes: vec![],
                oldest_offset: 0,
                next_offset: 0,
                lossy: false,
            });
        };
        let start = usize::try_from(offset.saturating_sub(output.oldest_offset))
            .unwrap_or(usize::MAX)
            .min(output.bytes.len());
        Ok(JobOutputRead {
            full_output: output.full_output.clone(),
            bytes: output.bytes[start..].to_vec(),
            oldest_offset: output.oldest_offset,
            next_offset: output.next_offset,
            lossy: offset < output.oldest_offset,
        })
    }
    fn stream_end(&self, stream: JobStream) -> rsi_jobs::Result<u64> {
        Ok(if stream == JobStream::Stderr {
            self.stderr_end()
        } else {
            0
        })
    }
    fn cancel(&self) {
        self.cancel.cancel();
    }
    async fn wait(&self) -> rsi_jobs::Result<JobTerminal> {
        let mut outcome = self.outcome.clone();
        let settled = outcome.wait_for(Option::is_some).await;
        let published = settled.as_deref().ok().and_then(Option::as_ref);
        let result = published.map_or(Err(&ProgramError::OutcomeUnknown), |o| o.result.as_ref());
        Ok(JobTerminal {
            status: if matches!(result, Err(ProgramError::OutcomeUnknown)) {
                JobStatus::OutcomeUnknown
            } else if published.is_some_and(|o| o.cancelled) {
                JobStatus::Cancelled
            } else if result.is_ok() {
                JobStatus::Completed
            } else {
                JobStatus::Failed
            },
            exit_code: None,
            signal: None,
            message: result
                .err()
                .map(|message| message.to_string().chars().take(1024).collect()),
        })
    }
}
pub(crate) async fn wait_result(mut outcome: OutcomeReceiver) -> Result<Arc<Value>, ProgramError> {
    let settled = outcome
        .wait_for(Option::is_some)
        .await
        .map_err(|_| ProgramError::OutcomeUnknown)?;
    settled
        .as_ref()
        .expect("waited for settlement")
        .result
        .clone()
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Frame {
    Call {
        id: u64,
        method: String,
        arguments: Value,
    },
    Result {
        value: Value,
        bindings: Option<Box<RawValue>>,
    },
    Error(String),
}
#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum HostFrame<'a> {
    Start {
        script: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        bindings: Option<&'a RawValue>,
        #[serde(serialize_with = "binding_names")]
        definitions: &'a [ToolDefinition],
        maximum_calls: usize,
    },
    Reply {
        id: u64,
        value: &'a ToolResult,
    },
    #[serde(rename = "reply")]
    Rejected {
        id: u64,
        error: String,
    },
}
fn binding_names<S: serde::Serializer>(
    tools: &[ToolDefinition],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(tools.iter().map(ToolDefinition::name))
}

type Calls = FuturesUnordered<BoxFuture<'static, (u64, Result<Arc<ToolResult>, ProgramError>)>>;
type Spawn = BoxFuture<'static, Result<ManagedDuplexProcess, ProgramError>>;

struct ProgramOutput {
    value: Value,
    bindings: Option<(Scope, Box<RawValue>)>,
}

// Resource slots live outside the caught/abortable driver. A dropped driver
// transfers them, including a move-only pending spawn, without replaying work.
struct Execution {
    control: Arc<Control>,
    spawning: Option<Spawn>,
    process: Option<ManagedDuplexProcess>,
    rpc_cancel: CancellationToken,
    calls: Calls,
    completion: CompletionSender,
}
impl Execution {
    async fn drive(
        &mut self,
        request: Request,
        launch: Spawn,
    ) -> Result<ProgramOutput, ProgramError> {
        tokio::select! {
            biased;
            () = self.control.cancel.cancelled() => return Err("program cancelled before start".into()),
            () = self.control.start.cancelled() => {}
        }
        self.spawning = Some(launch);
        self.obtain_process().await?;
        let process = self.process.as_ref().ok_or(ProgramError::OutcomeUnknown)?;
        let (value, bindings) = run_exchange(
            process.stdin(),
            process.stdout(),
            &request,
            &self.control.cancel,
            &mut self.calls,
            &self.rpc_cancel,
        )
        .await?;
        Ok(ProgramOutput {
            value,
            bindings: request.scope.zip(bindings),
        })
    }

    async fn obtain_process(&mut self) -> Result<(), ProgramError> {
        if let Some(spawning) = self.spawning.as_mut() {
            let result = spawning.await;
            self.spawning.take();
            self.process = Some(result?);
        }
        Ok(())
    }

    async fn settle(&mut self, mut result: Result<ProgramOutput, ProgramError>) {
        // Abort can re-enter settlement: termination is idempotent, and Process
        // settlement re-observes retained control. Dropping calls.next() does
        // not drop its queued handlers; the spawn/call futures stay in self.
        if let Err(error) = self.obtain_process().await {
            merge_error(&mut result, error);
        }
        self.rpc_cancel.cancel();
        if let Some(process) = &self.process
            && let Err(error) = contain_sync(|| process.terminate())
        {
            merge_error(&mut result, error);
        }
        result = drain_calls(&mut self.calls, result).await;
        let mut stderr = None;
        if let Some(process) = &self.process {
            if let Err(error) =
                contain(async { process.wait_settlement().await.map_err(ProgramError::from) }).await
            {
                merge_error(&mut result, error);
            }
            match contain_sync(|| process.stderr().read_from(0)) {
                Ok(Ok(read)) => stderr = Some(read),
                // A panic violates the Process boundary even though ordinary stderr
                // read errors only lose diagnostics; script success is still provisional.
                Err(error) => merge_error(&mut result, error),
                Ok(Err(_)) => {}
            }
        }
        let cancelled = self.control.cancel.is_cancelled();
        let result = result.and_then(|output| {
            if cancelled {
                return Err("program cancelled".into());
            }
            if let Some(((scope, stamp), bindings)) = output.bindings {
                scope.store(stamp, bindings);
            }
            Ok(Arc::new(output.value))
        });
        self.completion.send_replace(Some(Outcome {
            result,
            cancelled,
            stderr,
        }));
    }
}

fn merge_error(result: &mut Result<ProgramOutput, ProgramError>, error: ProgramError) {
    if error == ProgramError::OutcomeUnknown || result.is_ok() {
        *result = Err(error);
    }
}

// Only a tracked task drives this guard. Dropping the guard precedes dropping
// that task's tracker token, including an abort before its first poll.
struct ExecutionGuard {
    state: Option<Execution>,
    tasks: tokio_util::task::TaskTracker,
    runtime: tokio::runtime::Handle,
}
impl ExecutionGuard {
    fn new(state: Execution, tasks: tokio_util::task::TaskTracker) -> Self {
        Self {
            state: Some(state),
            tasks,
            runtime: tokio::runtime::Handle::current(),
        }
    }
    async fn run(mut self, request: Request, launch: Spawn) {
        let state = self.state.as_mut().expect("owned execution");
        let result = contain(state.drive(request, launch)).await;
        state.settle(result).await;
        self.state.take();
    }
}
impl Drop for ExecutionGuard {
    fn drop(&mut self) {
        if let Some(mut state) = self.state.take() {
            state.control.cancel.cancel();
            state.rpc_cancel.cancel();
            // Acquiring the new tracker token precedes releasing this task's
            // token. The continuation is deliberately not another restart guard.
            // Orderly retirement keeps this runtime alive through the transfer.
            self.tasks.spawn_on(
                async move { state.settle(Err(ProgramError::OutcomeUnknown)).await },
                &self.runtime,
            );
        }
    }
}

pub(crate) async fn contain<T>(
    future: impl std::future::Future<Output = Result<T, ProgramError>>,
) -> Result<T, ProgramError> {
    match std::panic::AssertUnwindSafe(future).catch_unwind().await {
        Ok(result) => result,
        Err(payload) => {
            discard_panic(payload);
            Err(ProgramError::OutcomeUnknown)
        }
    }
}
pub(crate) fn contain_sync<T>(operation: impl FnOnce() -> T) -> Result<T, ProgramError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)).map_err(|payload| {
        discard_panic(payload);
        ProgramError::OutcomeUnknown
    })
}
fn discard_panic(payload: Box<dyn std::any::Any + Send>) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload))) {
        // As in Meta's private containment: a hostile destructor cannot block
        // settlement. Only the payload of that destructor's panic is forgotten.
        if let Err(payload) =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload)))
        {
            std::mem::forget(payload);
        }
    }
}

fn start_frame(request: &Request) -> Result<Vec<u8>, ProgramError> {
    let saved = request
        .scope
        .as_ref()
        .and_then(|(scope, stamp)| scope.take(stamp));
    let start = |bindings| HostFrame::Start {
        script: &request.script,
        bindings: request.scope.as_ref().map(|_| bindings),
        definitions: &request.definitions,
        maximum_calls: MAXIMUM_PROGRAM_OUTSTANDING_CALLS,
    };
    let bindings = saved.as_deref().unwrap_or(RawValue::NULL);
    let mut bytes = Vec::with_capacity(128 + request.script.len() + bindings.get().len());
    encode_frame(&mut bytes, &start(bindings))?;
    if bytes.len() > MAXIMUM_FRAME + 4 && saved.is_some() {
        // Scope is optional. Never let a larger script or changed catalog
        // turn the previous call's intermediates into a launch failure.
        encode_frame(&mut bytes, &start(RawValue::NULL))?;
    }
    Ok(bytes)
}

async fn run_exchange(
    input: Arc<dyn DuplexInput>,
    output: Arc<dyn DuplexOutput>,
    request: &Request,
    cancel: &CancellationToken,
    calls: &mut Calls,
    rpc_cancel: &CancellationToken,
) -> Result<(Value, Option<Box<RawValue>>), ProgramError> {
    let mut bytes = start_frame(request)?;
    let mut last_id = 0;
    let mut remaining = request.maximum_subcalls;
    let reading = read_frame(output.as_ref());
    tokio::pin!(reading);
    loop {
        let (id, value) = {
            let write = write_encoded(input.as_ref(), &mut bytes, cancel);
            tokio::pin!(write);
            let mut pending = true;
            loop {
                // Node can synchronously write an entire burst before reading our
                // first reply. Keep that partial write alive while draining calls.
                let can_read = !pending
                    || (last_id != 0 && calls.len() + 1 < MAXIMUM_PROGRAM_OUTSTANDING_CALLS);
                let frame = tokio::select! {
                    biased;
                    () = cancel.cancelled(), if !pending => return Err("program cancelled".into()),
                    result = &mut write, if pending => {
                        result?;
                        pending = false;
                        continue;
                    }
                    Some(reply) = calls.next(), if !pending && !calls.is_empty() => break reply,
                    frame = &mut reading, if can_read => frame?,
                };
                match frame {
                    Frame::Call {
                        id,
                        method,
                        arguments,
                    } => {
                        if id <= last_id
                            || calls.len() >= MAXIMUM_PROGRAM_OUTSTANDING_CALLS
                            || method.len() > rsi_tools_protocol::MAXIMUM_TOOL_IDENTIFIER_BYTES
                        {
                            return Err("invalid or excessive program RPC admission".into());
                        }
                        if remaining == 0 {
                            return Err("program subcall allowance exhausted".into());
                        }
                        remaining -= 1;
                        last_id = id;
                        reading.set(read_frame(output.as_ref()));
                        let handler = request.rpc.clone();
                        let cancellation = rpc_cancel.clone();
                        calls.push(
                            async move {
                                let result = contain(async move {
                                    handler
                                        .call(method, arguments, cancellation)
                                        .await
                                        .map_err(ProgramError::from)
                                })
                                .await;
                                (id, result)
                            }
                            .boxed(),
                        );
                    }
                    Frame::Result { value, bindings } => {
                        if !calls.is_empty() {
                            return Err("program returned with outstanding RPC calls".into());
                        }
                        if pending {
                            write.await?;
                        }
                        rsi_api_protocol::measure_json(&value, MAXIMUM_RESULT)
                            .map_err(|_| "program result exceeds 256 KiB")?;
                        return Ok((value, bindings.filter(|state| state.get().starts_with('{'))));
                    }
                    Frame::Error(mut message) => {
                        message.truncate(message.floor_char_boundary(4096));
                        return Err(ProgramError::Failed(message));
                    }
                }
            }
        };
        let reply = match &value {
            Ok(value) => HostFrame::Reply { id, value },
            Err(ProgramError::OutcomeUnknown) => return Err(ProgramError::OutcomeUnknown),
            Err(error) => HostFrame::Rejected {
                id,
                error: error.to_string(),
            },
        };
        encode_frame(&mut bytes, &reply)?;
    }
}

async fn drain_calls<T>(
    calls: &mut Calls,
    mut result: Result<T, ProgramError>,
) -> Result<T, ProgramError> {
    while let Some((_, reply)) = calls.next().await {
        if reply == Err(ProgramError::OutcomeUnknown) {
            result = Err(ProgramError::OutcomeUnknown);
        }
    }
    result
}

#[cfg(test)]
async fn exchange(
    input: Arc<dyn DuplexInput>,
    output: Arc<dyn DuplexOutput>,
    request: &Request,
    cancel: &CancellationToken,
) -> Result<Value, ProgramError> {
    let rpc_cancel = cancel.child_token();
    let mut calls = Calls::new();
    let result = run_exchange(input, output, request, cancel, &mut calls, &rpc_cancel).await;
    rpc_cancel.cancel();
    drain_calls(&mut calls, result)
        .await
        .map(|(value, _)| value)
}
async fn read_frame(output: &dyn DuplexOutput) -> Result<Frame, ProgramError> {
    let prefix = read_bytes(output, 4).await?;
    let length = usize::try_from(u32::from_be_bytes(
        prefix.try_into().map_err(|_| "invalid program prefix")?,
    ))
    .map_err(|_| "program frame overflow")?;
    if length == 0 || length > MAXIMUM_FRAME {
        return Err("program frame exceeds 1 MiB".into());
    }
    serde_json::from_slice(&read_bytes(output, length).await?)
        .map_err(|error| ProgramError::Failed(format!("invalid program frame: {error}")))
}
async fn read_bytes(output: &dyn DuplexOutput, length: usize) -> Result<Vec<u8>, ProgramError> {
    let first = output
        .read(length.min(rsi_process::MAXIMUM_DUPLEX_CHUNK_BYTES))
        .await
        .map_err(ProgramError::from)?;
    let mut bytes = first.bytes;
    let mut eof = first.eof;
    if !eof && bytes.len() < length {
        bytes.reserve_exact(length - bytes.len());
    }
    while bytes.len() < length {
        if eof {
            return Err("program ended before its final frame".into());
        }
        let read = output
            .read((length - bytes.len()).min(rsi_process::MAXIMUM_DUPLEX_CHUNK_BYTES))
            .await
            .map_err(ProgramError::from)?;
        bytes.extend(read.bytes);
        eof = read.eof;
    }
    Ok(bytes)
}
fn encode_frame(bytes: &mut Vec<u8>, value: &impl serde::Serialize) -> Result<(), ProgramError> {
    bytes.clear();
    bytes.extend_from_slice(&[0; 4]);
    serde_json::to_writer(bytes, value).map_err(|error| ProgramError::Failed(error.to_string()))
}

async fn write_encoded(
    input: &dyn DuplexInput,
    bytes: &mut [u8],
    cancellation: &CancellationToken,
) -> Result<(), ProgramError> {
    let length = bytes.len() - 4;
    if length > MAXIMUM_FRAME {
        return Err("program frame exceeds 1 MiB".into());
    }
    let prefix = u32::try_from(length).expect("1 MiB fits in a u32");
    bytes[..4].copy_from_slice(&prefix.to_be_bytes());
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + rsi_process::MAXIMUM_DUPLEX_CHUNK_BYTES).min(bytes.len());
        let written = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err("program cancelled".into()),
            result = input.write(&bytes[offset..end]) => result.map_err(ProgramError::from)?,
        };
        offset += written;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
