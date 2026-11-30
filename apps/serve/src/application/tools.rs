use super::failure;
use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    AgentCompositionError, RequestCallbacks, RequestInputContext, RequestToolCatalog,
    RequestToolSource,
};
use rsi_agent_session_protocol::{
    AgentPresetId, EffectId, ExecutionLocation, SessionHeader, SessionId,
};
use rsi_agent_turn_protocol::AgentCallerAuthority;
use rsi_credentials_protocol::SecretValue;
use rsi_tools_protocol::{
    ToolCatalogProvider, ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolInteraction,
    ToolOutput, ToolRegistration, ToolResult, ToolRunPolicy,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::CancellationToken;

const MAX_RESPONSE: usize = 32 * 1024 * 1024;
mod native;
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Listener {
    protocol: u32,
    generation: String,
    port: u16,
}
impl Listener {
    pub(super) fn validate(&self) -> rsi_meta::Result<()> {
        if self.protocol != 18 || self.port == 0 {
            return Err(failure("invalid application tool listener"));
        }
        rsi_agent_session_protocol::validate_identifier("application generation", &self.generation)
            .map_err(failure)
    }
}

#[derive(Debug)]
struct Endpoint {
    listener: Listener,
    key: SecretValue,
    client: reqwest::Client,
    retired: CancellationToken,
    views: Arc<Semaphore>,
    started: std::sync::Mutex<Vec<Arc<AgentCallerAuthority>>>,
}

/// The capability expires with the started call, including cancellation.
struct StartedTool<'a> {
    endpoint: &'a Endpoint,
    caller: Arc<AgentCallerAuthority>,
}
impl<'a> StartedTool<'a> {
    fn hold(endpoint: &'a Endpoint, caller: Arc<AgentCallerAuthority>) -> Self {
        endpoint
            .started
            .lock()
            .expect("application tool calls")
            .push(caller.clone());
        Self { endpoint, caller }
    }
}
impl Drop for StartedTool<'_> {
    fn drop(&mut self) {
        let mut started = self
            .endpoint
            .started
            .lock()
            .expect("application tool calls");
        let index = started
            .iter()
            .position(|call| Arc::ptr_eq(call, &self.caller))
            .expect("held call");
        started.swap_remove(index);
    }
}
impl Endpoint {
    async fn release_view(&self, id: &str) {
        let request = json!({"view":id});
        let mut delay = Duration::from_millis(100);
        loop {
            match self.call::<Value>("release", &request, 128).await {
                Err(ToolError::OutcomeUnknown | ToolError::Capacity) => {}
                _ => return,
            }
            // Release is idempotent and belongs only to this process generation.
            tokio::select! { biased;
                () = self.retired.cancelled() => return,
                () = tokio::time::sleep(delay) => {},
            }
            delay = (delay * 2).min(Duration::from_secs(1));
        }
    }

    async fn call<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &(impl Serialize + Sync),
        maximum: usize,
    ) -> Result<T, ToolError> {
        let read = async {
            let request = self
                .client
                .post(format!("http://127.0.0.1:{}/v1/{path}", self.listener.port))
                .header("authorization", self.key.expose_secret())
                .header("content-type", "application/json")
                .body(
                    serde_json::to_vec(body)
                        .map_err(|_| ToolError::InvalidInput("application tool payload".into()))?,
                );
            let request = if matches!(path, "capture" | "prepare" | "start" | "stopping") {
                request
            } else {
                request.timeout(Duration::from_secs(10))
            };
            let reply = request
                .send()
                .await
                .map_err(|_| ToolError::OutcomeUnknown)?;
            if reply.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
                return Err(ToolError::Capacity);
            }
            let status = reply.status();
            if !status.is_success() {
                let mut message = format!("application tool {path} returned {status}");
                if status == reqwest::StatusCode::BAD_REQUEST
                    && let Ok(bytes) = response_bytes(reply, 4 * 1024).await
                    && let Ok(body) = serde_json::from_slice::<Value>(&bytes)
                    && let Some(detail) = body["error"].as_str().filter(|detail| !detail.is_empty())
                {
                    message.push_str(": ");
                    message.extend(detail.chars().filter(|c| !c.is_control()).take(512));
                }
                return Err(ToolError::Execution(message));
            }
            let bytes = response_bytes(reply, maximum).await?;
            serde_json::from_slice(&bytes)
                .map_err(|_| ToolError::Execution("invalid application tool response".into()))
        };
        tokio::select! {biased; ()=self.retired.cancelled()=>Err(ToolError::OutcomeUnknown), result=read=>result}
    }
}

async fn response_bytes(
    mut reply: reqwest::Response,
    maximum: usize,
) -> Result<Vec<u8>, ToolError> {
    if reply
        .content_length()
        .is_some_and(|len| len > maximum as u64)
    {
        return Err(ToolError::Capacity);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| ToolError::OutcomeUnknown)? {
        if chunk.len() > maximum - bytes.len() {
            return Err(ToolError::Capacity);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

const MAXIMUM_CAPTURED_VIEWS: usize = 256;

#[derive(Clone, Debug)]
enum ToolSourceState {
    Preparing,
    Native,
    Ready(Arc<Endpoint>),
    Failed(Arc<str>),
}

#[derive(Debug)]
pub(super) struct Source {
    replaced_preset_tools: Option<Arc<BTreeSet<String>>>,
    replace_tools_in_presets: Option<BTreeSet<AgentPresetId>>,
    catalogs: Arc<dyn ToolCatalogProvider>,
    state: watch::Receiver<ToolSourceState>,
    lifetime: CancellationToken,
}
/// Owned by the application supervisor. A failed startup drops the last sender.
#[derive(Clone, Debug)]
pub(super) struct Publisher {
    state: watch::Sender<ToolSourceState>,
    draining: Arc<std::sync::Mutex<Vec<std::sync::Weak<Endpoint>>>>,
    client: reqwest::Client,
}

impl Source {
    pub(super) fn new(
        catalogs: Arc<dyn ToolCatalogProvider>,
        lifetime: CancellationToken,
        replaced_preset_tools: BTreeSet<String>,
        replace_tools_in_presets: Option<BTreeSet<AgentPresetId>>,
    ) -> rsi_meta::Result<(Self, Publisher)> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .pool_idle_timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(failure)?;
        let (sender, state) = watch::channel(ToolSourceState::Preparing);
        Ok((
            Self {
                replaced_preset_tools: (!replaced_preset_tools.is_empty())
                    .then(|| Arc::new(replaced_preset_tools)),
                replace_tools_in_presets,
                catalogs,
                state,
                lifetime,
            },
            Publisher {
                state: sender,
                draining: Arc::default(),
                client,
            },
        ))
    }
}

impl Endpoint {
    fn has_active_work(&self) -> bool {
        !self.retired.is_cancelled()
            && (self.views.available_permits() < MAXIMUM_CAPTURED_VIEWS
                || !self.started.lock().expect("application tool calls").is_empty())
    }
}

impl Publisher {
    pub(super) fn set_native(&self) {
        let previous = self.state.send_replace(ToolSourceState::Native);
        if let ToolSourceState::Ready(endpoint) = previous
            && endpoint.has_active_work()
        {
            let mut draining = self.draining.lock().expect("draining tool endpoints");
            draining.retain(|weak| weak.upgrade().is_some_and(|ep| ep.has_active_work()));
            draining.push(Arc::downgrade(&endpoint));
        }
    }

    pub(super) fn set_preparing(&self) {
        let previous = self.state.send_replace(ToolSourceState::Preparing);
        if let ToolSourceState::Ready(endpoint) = previous
            && endpoint.has_active_work()
        {
            let mut draining = self.draining.lock().expect("draining tool endpoints");
            draining.retain(|weak| weak.upgrade().is_some_and(|ep| ep.has_active_work()));
            draining.push(Arc::downgrade(&endpoint));
        }
    }

    pub(super) fn set_failed(&self, reason: Arc<str>) {
        self.state.send_replace(ToolSourceState::Failed(reason));
    }

    pub(super) fn has_active_work(&self) -> bool {
        if let ToolSourceState::Ready(endpoint) = &*self.state.borrow()
            && endpoint.has_active_work()
        {
            return true;
        }
        let mut draining = self.draining.lock().expect("draining tool endpoints");
        draining.retain(|weak| weak.upgrade().is_some_and(|ep| ep.has_active_work()));
        !draining.is_empty()
    }

    pub(super) fn started_tool(
        &self,
        generation: &str,
        session: &SessionId,
        effect: &EffectId,
    ) -> Option<Arc<AgentCallerAuthority>> {
        let lookup = |endpoint: &Endpoint| -> Option<Arc<AgentCallerAuthority>> {
            if endpoint.listener.generation != generation || endpoint.retired.is_cancelled() {
                return None;
            }
            endpoint
                .started
                .lock()
                .expect("application tool calls")
                .iter()
                .find(|call| call.session_id() == session && call.tool_effect_id() == Some(effect))
                .cloned()
        };
        if let ToolSourceState::Ready(endpoint) = &*self.state.borrow()
            && let Some(found) = lookup(endpoint)
        {
            return Some(found);
        }
        let mut draining = self.draining.lock().expect("draining tool endpoints");
        draining.retain(|weak| weak.upgrade().is_some_and(|ep| !ep.retired.is_cancelled()));
        for weak in draining.iter() {
            if let Some(endpoint) = weak.upgrade()
                && let Some(found) = lookup(&endpoint)
            {
                return Some(found);
            }
        }
        None
    }

    pub(super) fn publish(&self, listener: Listener, key: SecretValue, retired: CancellationToken) {
        self.state.send_replace(ToolSourceState::Ready(Arc::new(Endpoint {
            listener,
            key,
            retired,
            client: self.client.clone(),
            views: Arc::new(Semaphore::new(MAXIMUM_CAPTURED_VIEWS)),
            started: Default::default(),
        })));
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Captured {
    generation: String,
    view: String,
    tools: Vec<Row>,
    instructions: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    definition: ToolDefinition,
    registration: String,
    requires_full_access: bool,
    #[serde(rename = "timeout_ms", deserialize_with = "tool_deadline")]
    deadline: Option<Duration>,
}

fn tool_deadline<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Duration>, D::Error> {
    let milliseconds = Option::<f64>::deserialize(deserializer)?;
    milliseconds
        .map(|milliseconds| {
            let duration = Duration::try_from_secs_f64(milliseconds / 1000.0)
                .map_err(|_| serde::de::Error::custom("invalid application Tool timeout_ms"))?;
            if duration.is_zero() || std::time::Instant::now().checked_add(duration).is_none() {
                return Err(serde::de::Error::custom(
                    "application Tool timeout_ms is not a positive representable deadline",
                ));
            }
            Ok(duration)
        })
        .transpose()
}
#[derive(Debug)]
struct View {
    id: String,
    session: rsi_agent_session_protocol::SessionId,
    endpoint: Arc<Endpoint>,
    lifetime: CancellationToken,
    release_permit: Option<OwnedSemaphorePermit>,
}
impl Drop for View {
    fn drop(&mut self) {
        if !self.endpoint.retired.is_cancelled()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let endpoint = self.endpoint.clone();
            let id = self.id.clone();
            let permit = self.release_permit.take();
            runtime.spawn(async move {
                let _permit = permit;
                endpoint.release_view(&id).await;
            });
        }
    }
}
fn invalid(error: impl std::fmt::Display) -> AgentCompositionError {
    AgentCompositionError::InvalidInput(error.to_string())
}

#[async_trait]
impl RequestToolSource for Source {
    fn replaced_preset_tools(&self, preset: &AgentPresetId) -> Option<Arc<BTreeSet<String>>> {
        if matches!(&*self.state.borrow(), ToolSourceState::Native) {
            return None;
        }
        self.replaced_preset_tools
            .as_ref()
            .filter(|_| {
                self.replace_tools_in_presets
                    .as_ref()
                    .is_none_or(|ids| ids.contains(preset))
            })
            .cloned()
    }
    async fn await_input_preparer(
        &self,
        header: &SessionHeader,
    ) -> rsi_agent_composition_protocol::Result<bool> {
        if header.coordinates().location() != &ExecutionLocation::Local {
            return Ok(false);
        }
        let mut states = self.state.clone();
        loop {
            let current = states.borrow_and_update().clone();
            match current {
                ToolSourceState::Native => return Ok(false),
                ToolSourceState::Ready(peer) if !peer.retired.is_cancelled() => return Ok(true),
                ToolSourceState::Failed(reason) => return Err(invalid(reason)),
                ToolSourceState::Preparing | ToolSourceState::Ready(_) => {}
            }
            tokio::select! { biased;
                () = self.lifetime.cancelled() => return Err(AgentCompositionError::ShuttingDown),
                result = states.changed() => {
                    result.map_err(|_| invalid("application stopped before its input preparer became ready"))?;
                }
            }
        }
    }

    async fn capture(
        &self,
        header: &SessionHeader,
        selection: &rsi_agent_session_protocol::ModelSelection,
        reserved: &BTreeSet<String>,
        stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<RequestToolCatalog> {
        if header.coordinates().location() != &ExecutionLocation::Local {
            return Err(invalid("application tools require a local workspace"));
        }
        let endpoint = match self.state.borrow().clone() {
            ToolSourceState::Native => return Ok(RequestToolCatalog::empty("native")),
            ToolSourceState::Failed(reason) => return Err(invalid(reason)),
            ToolSourceState::Ready(ep) if !ep.retired.is_cancelled() => ep,
            ToolSourceState::Preparing | ToolSourceState::Ready(_) => {
                return Err(invalid("application tools are preparing"));
            }
        };
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(invalid)?;
        let release_permit = endpoint
            .views
            .clone()
            .try_acquire_owned()
            .map_err(|_| AgentCompositionError::Capacity)?;
        let view = Arc::new(View {
            id: hex::encode(nonce),
            session: header.session_id().clone(),
            endpoint: endpoint.clone(),
            lifetime: self.lifetime.clone(),
            release_permit: Some(release_permit),
        });
        let mut model_selection =
            json!({"provider":selection.model.deployment(),"model":selection.model.model()});
        if let Some(effort) = &selection.reasoning_effort {
            model_selection["reasoningEffort"] = json!(effort.as_str());
        }
        let request = json!({"view":view.id,"modelSelection":model_selection,"reserved":reserved,"allowed":header.delegation_policy().map(rsi_agent_session_protocol::DelegationPolicy::tools),
            "header":{"version":4,"id":header.session_id(),"cwd":header.canonical_cwd(),"createdAt":header.created_at_ms()}});
        let captured: Captured = tokio::select! {biased; ()=stop.cancelled()=>return Err(AgentCompositionError::ShuttingDown),
        result=endpoint.call("capture",&request,1024*1024)=>result.map_err(invalid)?};
        if captured.generation != endpoint.listener.generation
            || captured.view != view.id
            || captured.tools.len() + reserved.len() > rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS
        {
            return Err(invalid("application tool capture differs from admission"));
        }
        let stage = self.catalogs.begin_stage().map_err(invalid)?;
        let mut registrations = BTreeMap::new();
        let tools = captured
            .tools
            .into_iter()
            .map(|row| {
                let name = row.definition.name().to_owned();
                registrations.insert(name.clone(), row.registration.clone());
                ToolRegistration {
                    definition: if row.requires_full_access {
                        row.definition.requiring_full_access()
                    } else {
                        row.definition
                    },
                    output: None,
                    run_policy: ToolRunPolicy {
                        interaction: ToolInteraction::Automatic,
                        deadline: row.deadline,
                    },
                    executor: Arc::new(Body {
                        view: view.clone(),
                        name,
                        registration: row.registration,
                    }),
                }
            })
            .collect::<Vec<_>>();
        let _lease = if tools.is_empty() {
            None
        } else {
            Some(stage.registrar().register_batch(tools).map_err(invalid)?)
        };
        let runtime = stage.seal().map_err(invalid)?;
        Ok(RequestToolCatalog {
            generation: captured.generation,
            registrations,
            runtime,
            instructions: captured.instructions,
            middleware: Some(view.clone()),
            callbacks: Some(view),
        })
    }
}

impl View {
    async fn callback<T: DeserializeOwned>(
        &self,
        name: &str,
        request: &(impl Serialize + Sync),
        maximum: usize,
        stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<T> {
        let observe = async {
            match self.endpoint.call(name, request, maximum).await {
                Err(ToolError::OutcomeUnknown) if !self.endpoint.retired.is_cancelled() => {
                    self.endpoint
                        .call(
                            "callback-outcome",
                            &json!({"view": self.id, "callback": name}),
                            maximum,
                        )
                        .await
                }
                result => result,
            }
        };
        tokio::select! {biased;
            () = stop.cancelled() => Err(AgentCompositionError::ShuttingDown),
            result = observe => result.map_err(invalid),
        }
    }
}

#[async_trait]
impl RequestCallbacks for View {
    async fn parallel_safe(
        &self,
        registration: &str,
        call: &rsi_ai_protocol::ToolCall,
        stop: &CancellationToken,
    ) -> bool {
        #[derive(Serialize)]
        struct Classification<'a> {
            view: &'a str,
            registration: &'a str,
            call: &'a rsi_ai_protocol::ToolCall,
        }
        let request = Classification {
            view: &self.id,
            registration,
            call,
        };
        tokio::select! { biased;
            () = stop.cancelled() => false,
            result = self.endpoint.call::<bool>("parallel-safe", &request, 8) => result.unwrap_or(false),
        }
    }

    async fn turn_stopping(
        &self,
        stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<()> {
        self.callback("stopping", &json!({"view": self.id}), 128, stop)
            .await
    }

    async fn prepare(
        &self,
        context: &RequestInputContext<'_>,
        stop: CancellationToken,
    ) -> rsi_agent_composition_protocol::Result<rsi_agent_session_protocol::StepInputDecision> {
        #[derive(Serialize)]
        struct Request<'a, 'b> {
            view: &'a str,
            session: &'a rsi_agent_session_protocol::SessionId,
            input: &'a RequestInputContext<'b>,
        }
        let request = Request {
            view: &self.id,
            session: &self.session,
            input: context,
        };
        self.callback(
            "prepare",
            &request,
            rsi_agent_session_protocol::MAXIMUM_SESSION_FACT_BYTES,
            stop,
        )
        .await
    }
}

#[derive(Debug)]
struct Body {
    view: Arc<View>,
    name: String,
    registration: String,
}
#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Outcome {
    Pending,
    Settled { result: ToolOutput },
    Unknown,
}
#[async_trait]
impl ToolExecutor for Body {
    async fn execute(
        &self,
        args: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let caller = execution
            .extension::<AgentCallerAuthority>()
            .ok_or_else(|| {
                ToolError::Execution("missing started application tool authority".into())
            })?;
        if caller.session_id() != &self.view.session {
            return Err(ToolError::Execution(
                "application tool Session mismatch".into(),
            ));
        }
        let effect = caller.tool_effect_id().ok_or_else(|| {
            ToolError::Execution("application tool requires a started model effect".into())
        })?;
        let started = caller.tool_identity().ok_or(ToolError::OutcomeUnknown)?;
        if started.call_id() != execution.call_id || started.invocation_id() != effect.as_str() {
            return Err(ToolError::OutcomeUnknown);
        }
        let identity = json!({"view":self.view.id,"session":caller.session_id(),"effect":effect,
            "registration":self.registration,"identity":started});
        let mut request = identity.clone();
        request["name"] = json!(self.name);
        request["args"] = args;
        if execution.cancellation.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let _started = StartedTool::hold(&self.view.endpoint, caller);
        self.view
            .start_and_observe(&request, &identity, &execution.cancellation)
            .await
    }
}

impl View {
    async fn start_and_observe(
        &self,
        request: &Value,
        identity: &Value,
        stop: &CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let observing = self.run(request, identity, stop);
        tokio::pin!(observing);
        tokio::select! {biased;
            result=&mut observing=>result,
            ()=self.lifetime.cancelled()=>Err(ToolError::OutcomeUnknown),
            ()=stop.cancelled()=>tokio::time::timeout(Duration::from_secs(5), observing)
                .await.unwrap_or(Err(ToolError::OutcomeUnknown)),
        }
    }
    async fn run(
        &self,
        request: &Value,
        identity: &Value,
        stop: &CancellationToken,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        // A lost start reply authorizes only outcome lookup.
        let start = tokio::select! {biased;
            reply=self.endpoint.call::<Outcome>("start", request, MAX_RESPONSE)=>reply,
            ()=stop.cancelled()=>Err(ToolError::OutcomeUnknown),
        };
        match start {
            Ok(Outcome::Settled { result }) => {
                return result.into_result().map_err(|_| ToolError::OutcomeUnknown);
            }
            Ok(Outcome::Unknown) => return Err(ToolError::OutcomeUnknown),
            Ok(Outcome::Pending) | Err(ToolError::OutcomeUnknown | ToolError::Execution(_)) => {}
            Err(error) => return Err(error),
        }
        let endpoint = &self.endpoint;
        let mut cancel_sent = false;
        loop {
            if endpoint.retired.is_cancelled() {
                return Err(ToolError::OutcomeUnknown);
            }
            let cancelling = stop.is_cancelled();
            if cancelling && !cancel_sent {
                cancel_sent = endpoint
                    .call::<Value>("cancel", identity, 128)
                    .await
                    .is_ok_and(|reply| reply["accepted"] == true);
            }
            let outcome = tokio::select! {biased;
                ()=stop.cancelled(), if !cancelling=>continue,
                result=endpoint.call::<Outcome>("outcome", identity, MAX_RESPONSE)=>result,
            };
            match outcome {
                Ok(Outcome::Settled { result }) => {
                    return result.into_result().map_err(|_| ToolError::OutcomeUnknown);
                }
                Ok(Outcome::Pending) | Err(ToolError::OutcomeUnknown | ToolError::Capacity) => {}
                Ok(Outcome::Unknown) | Err(_) => return Err(ToolError::OutcomeUnknown),
            }
            tokio::select! {biased;
                ()=self.lifetime.cancelled()=>return Err(ToolError::OutcomeUnknown),
                ()=endpoint.retired.cancelled()=>return Err(ToolError::OutcomeUnknown),
                ()=tokio::time::sleep(Duration::from_millis(100))=>{},
            }
        }
    }
}

#[cfg(test)]
mod tests;
