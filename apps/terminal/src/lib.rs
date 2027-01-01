//! Native terminal application plugins over independent domain capabilities.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
mod arguments;
mod devices;
mod document;
#[cfg(unix)]
pub use document::ManagementWriter;
mod export;
mod headless_commands;
mod inspector;
mod native_addons;
mod plugin;
pub mod presentation;
mod session_cli;
mod surfaces;
mod tui;
mod work;
use work::ApplicationWork;
#[cfg(test)]
mod tests;
use arguments::Command;
use arguments::{output_value, run_preset_value, session_value, usage};
pub use devices::HELP as DEVICES_HELP;
pub use inspector::HELP as INSPECTOR_HELP;
pub use native_addons::HELP as NATIVE_ADDONS_HELP;
pub use plugin::{
    CliFactory, DevicesFactory, HeadlessFactory, InspectorFactory, NativeAddonsFactory, TuiFactory,
};
use rsi_agent_session_protocol::{
    AgentControlRecordBody, AgentPresetId, MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS,
    MAXIMUM_TURN_TEXT_BYTES, MessageId, SessionFact, SessionFactBody, SessionId, TurnId,
    TurnOutcome,
};
use rsi_agent_turn_protocol::{CancelTarget, MessageState, ObservationCursor, SessionObservation};
use rsi_ai_protocol::{ContentDelta, LanguageEvent, ModelRef};
use rsi_application::RsiError;
use rsi_application::arguments::{path_value, set_flag, set_option, utf8};
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::{
    CreateSession, SessionError, SessionHandle, SessionInput as MessageInput, SessionService,
    SubmitInput,
};
use rsi_tools_protocol::ToolContent;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    future::Future as _,
    io::{Read as _, Write},
    path::PathBuf,
    sync::Arc,
    task::Poll,
    time::Duration,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
type Result<T, E = RsiError> = std::result::Result<T, E>;

/// Headless application options.
pub const HEADLESS_HELP: &str = "Usage: rsi headless TASK|--stdin [OPTIONS]\n\
  --cwd PATH  --resume SESSION | --session-id SESSION\n\
  --message-id MESSAGE  -i/--image PATH  --agent-preset ID\n\
  --deployment ID --model ID  --sandbox read-only|workspace-write|danger-full-access\n\
  --permission-mode read-only|workspace-write|auto|danger-full-access  --approval-policy ask|never\n\
  --output text|jsonl\n\
  --commands | --command INVOCATION_JSON | --command-status REQUEST_ID\n\
Session commands may precede TASK; list and status do not submit a message.\n";
/// Session management options.
pub const CLI_HELP: &str = "Usage: rsi cli [OPTIONS]\n\
  --cwd PATH  --resume SESSION | --history SESSION | --list | --session-id SESSION\n\
  --agent-preset ID  --output text|jsonl\n\
  --export SESSION|latest [-f markdown|md|json] [-i CONTENTS] [-o PATH]\n\
  --cas-gc-preview LIMIT | --cas-gc JSON | --cas-gc-status OPERATION_ID\n\
  --purge-preview JSON | --purge JSON | --purge-status OPERATION_ID\n";
/// Interactive terminal options.
pub const TUI_HELP: &str = "Usage: rsi tui [OPTIONS]\n\
  --cwd PATH  --resume SESSION | --session-id SESSION  --agent-preset ID\n";

#[derive(Clone, Debug)]
pub(crate) struct SessionCommand {
    maintenance: Option<MaintenanceCommand>,
    export: Option<String>,
    export_command: rsi_client::ExportCommand,
    list: bool,
    history: Option<SessionId>,
    cwd: Option<PathBuf>,
    resume: Option<SessionId>,
    session_id: Option<SessionId>,
    agent_preset: Option<AgentPresetId>,
    output: OutputMode,
}

#[derive(Clone, Debug)]
pub(crate) enum MaintenanceCommand {
    CasPreview(usize),
    CasCollect(rsi_agent_store_protocol::CasGcRequest),
    CasStatus(String),
    Preview(rsi_agent_store_protocol::PurgeRequest),
    Purge(rsi_agent_store_protocol::PurgeRequest),
    Status(String),
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum OutputMode {
    #[default]
    Text,
    Jsonl,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SessionSelection {
    Fresh {
        cwd: PathBuf,
        session_id: Option<SessionId>,
        agent_preset_id: Option<AgentPresetId>,
    },
    Resume {
        session_id: SessionId,
        cwd: Option<PathBuf>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct HeadlessTurnOptions {
    pub(crate) task: String,
    pub(crate) session: SessionSelection,
    pub(crate) message_id: Option<MessageId>,
    pub(crate) images: Vec<PathBuf>,
    pub(crate) model: Option<ModelRef>,
    pub(crate) sandbox: Option<SandboxMode>,
    pub(crate) permission: Option<Value>,
    pub(crate) output: OutputMode,
}

#[derive(Clone, Debug)]
pub(crate) enum CliEvent {
    Model {
        snapshot: rsi_agent_turn_protocol::ObservedModel,
    },
    Projections {
        snapshot: rsi_session_protocol::ProjectionSnapshot,
    },
    Interactions {
        snapshot: rsi_session_protocol::InteractionSnapshot,
    },
    Notice {
        kind: &'static str,
        value: Value,
    },
    Message {
        session_id: SessionId,
        message_id: MessageId,
        accepted_control_seq: u64,
    },
    Turn {
        session_id: SessionId,
        message_id: MessageId,
        turn_id: TurnId,
        claimed_fact_seq: u64,
    },
    Control {
        session_id: SessionId,
        record: rsi_agent_turn_protocol::ObservedControl,
        durable_control_seq: u64,
    },
    Fact {
        session_id: SessionId,
        fact: rsi_agent_turn_protocol::ObservedFact,
        durable_seq: u64,
    },
    Outcome {
        session_id: SessionId,
        turn_id: TurnId,
        outcome: TurnOutcome,
        durable_seq: u64,
    },
}

#[derive(Serialize)]
struct InteractionEnvelope<'a> {
    version: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    data: &'a rsi_session_protocol::InteractionSnapshot,
}

const JSONL_VERSION: u32 = 7;

impl CliEvent {
    fn json_line(&self) -> std::result::Result<String, serde_json::Error> {
        match self {
            Self::Model { .. } => Err(serde::ser::Error::custom(
                "model snapshots require bounded page delivery",
            )),
            Self::Projections { snapshot } => serde_json::to_string(
                &serde_json::json!({"version":JSONL_VERSION,"type":"projections","data":snapshot}),
            ),
            Self::Interactions { snapshot } => serde_json::to_string(&InteractionEnvelope {
                version: JSONL_VERSION,
                kind: "interactions",
                data: snapshot,
            }),
            Self::Notice { kind, value } => serde_json::to_string(
                &serde_json::json!({"version":JSONL_VERSION,"type":kind,"data":value}),
            ),
            Self::Message {
                session_id,
                message_id,
                accepted_control_seq,
            } => serde_json::to_string(&MessageEnvelope {
                version: JSONL_VERSION,
                kind: "message",
                session_id,
                message_id,
                accepted_control_seq: *accepted_control_seq,
            }),
            Self::Turn {
                session_id,
                message_id,
                turn_id,
                claimed_fact_seq,
            } => serde_json::to_string(&TurnEnvelope {
                version: JSONL_VERSION,
                kind: "turn",
                session_id,
                message_id,
                turn_id,
                claimed_fact_seq: *claimed_fact_seq,
            }),
            Self::Control {
                session_id,
                record,
                durable_control_seq,
            } => serde_json::to_string(&ControlEnvelope {
                version: JSONL_VERSION,
                kind: "control",
                data: ControlData {
                    session_id,
                    record,
                    durable_control_seq: *durable_control_seq,
                },
            }),
            Self::Fact {
                session_id,
                fact,
                durable_seq,
            } => serde_json::to_string(&LiveFactEnvelope {
                version: JSONL_VERSION,
                kind: "fact",
                session_id,
                fact,
                durable_seq: *durable_seq,
            }),
            Self::Outcome {
                session_id,
                turn_id,
                outcome,
                durable_seq,
            } => serde_json::to_string(&OutcomeEnvelope {
                version: JSONL_VERSION,
                kind: "outcome",
                session_id,
                turn_id,
                outcome,
                durable_seq: *durable_seq,
            }),
        }
    }
}

#[derive(Serialize)]
struct ControlEnvelope<'a> {
    version: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    data: ControlData<'a>,
}

#[derive(Serialize)]
struct ControlData<'a> {
    session_id: &'a SessionId,
    record: &'a rsi_agent_session_protocol::AgentControlRecord,
    durable_control_seq: u64,
}

#[derive(Serialize)]
pub(crate) struct MessageEnvelope<'a> {
    version: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a SessionId,
    message_id: &'a MessageId,
    accepted_control_seq: u64,
}

#[derive(Serialize)]
pub(crate) struct TurnEnvelope<'a> {
    version: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a SessionId,
    message_id: &'a MessageId,
    turn_id: &'a TurnId,
    claimed_fact_seq: u64,
}

#[derive(Serialize)]
pub(crate) struct LiveFactEnvelope<'a> {
    version: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a SessionId,
    fact: &'a SessionFact,
    durable_seq: u64,
}

#[derive(Serialize)]
pub(crate) struct OutcomeEnvelope<'a> {
    version: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a SessionId,
    turn_id: &'a TurnId,
    outcome: &'a TurnOutcome,
    durable_seq: u64,
}

impl SessionCommand {
    pub(crate) fn parse(arguments: Vec<OsString>) -> Result<Self> {
        let mut command = Self {
            maintenance: None,
            export: None,
            export_command: rsi_client::ExportCommand::default(),
            list: false,
            history: None,
            cwd: None,
            resume: None,
            session_id: None,
            agent_preset: None,
            output: OutputMode::Text,
        };
        let mut arguments = arguments.into_iter();
        let mut output_set = false;
        let mut export_tokens = Vec::new();
        while let Some(argument) = arguments.next() {
            let argument = utf8(argument)?;
            match argument.as_str() {
                "--cas-gc-preview" | "--cas-gc" | "--cas-gc-status" | "--purge-preview"
                | "--purge" | "--purge-status" => {
                    let value =
                        rsi_application::arguments::string_value(&mut arguments, &argument)?;
                    set_option(
                        &mut command.maintenance,
                        parse_maintenance(&argument, value)?,
                        &argument,
                    )?;
                }
                "--export" => set_option(
                    &mut command.export,
                    rsi_application::arguments::string_value(&mut arguments, "--export")?,
                    "--export",
                )?,
                "-f" | "--format" | "-i" | "--include" | "-o" | "--export-path" => {
                    export_tokens.push(argument.clone());
                    export_tokens.push(rsi_application::arguments::string_value(
                        &mut arguments,
                        &argument,
                    )?);
                }
                option
                    if option.starts_with("--format=")
                        || option.starts_with("--include=")
                        || option.starts_with("--export-path=")
                        || option.starts_with("-f=")
                        || option.starts_with("-i=")
                        || option.starts_with("-o=") =>
                {
                    export_tokens.push(argument);
                }
                "--list" => set_flag(&mut command.list, "--list")?,
                "--history" => set_option(
                    &mut command.history,
                    session_value(&mut arguments, "--history")?,
                    "--history",
                )?,
                "--cwd" => set_option(
                    &mut command.cwd,
                    path_value(&mut arguments, "--cwd")?,
                    "--cwd",
                )?,
                "--resume" => set_option(
                    &mut command.resume,
                    session_value(&mut arguments, "--resume")?,
                    "--resume",
                )?,
                "--session-id" => set_option(
                    &mut command.session_id,
                    session_value(&mut arguments, "--session-id")?,
                    "--session-id",
                )?,
                "--agent-preset" => set_option(
                    &mut command.agent_preset,
                    run_preset_value(&mut arguments)?,
                    "--agent-preset",
                )?,

                "--output" => {
                    if output_set {
                        return Err(usage("duplicate --output"));
                    }
                    output_set = true;
                    command.output = output_value(&mut arguments)?;
                }
                option => {
                    return Err(usage(format!(
                        "unknown Session application argument `{option}`"
                    )));
                }
            }
        }
        command.parse_export(export_tokens, output_set)?;
        command.validate_selection()?;

        Ok(command)
    }
    fn parse_export(&mut self, export_tokens: Vec<String>, output_set: bool) -> Result<()> {
        if self.export.is_some() {
            if self.list
                || self.history.is_some()
                || self.resume.is_some()
                || self.session_id.is_some()
                || self.agent_preset.is_some()
                || output_set
            {
                return Err(usage(
                    "--export cannot be combined with Session selection or --output",
                ));
            }
            self.export_command = rsi_client::parse_export_tokens(export_tokens)
                .map_err(|error| usage(error.to_string()))?;
        } else if !export_tokens.is_empty() {
            return Err(usage("export format, include and path require --export"));
        }
        Ok(())
    }
    fn validate_selection(&self) -> Result<()> {
        if self.maintenance.is_some()
            && (self.list
                || self.export.is_some()
                || self.history.is_some()
                || self.resume.is_some()
                || self.cwd.is_some()
                || self.session_id.is_some()
                || self.agent_preset.is_some())
        {
            return Err(usage(
                "maintenance operations cannot be combined with Session selection",
            ));
        }

        if (u8::from(self.list)
            + u8::from(self.history.is_some())
            + u8::from(self.resume.is_some()))
            > 1
        {
            return Err(usage(
                "--list, --history and --resume are mutually exclusive",
            ));
        }
        if (self.list || self.history.is_some())
            && (self.cwd.is_some() || self.session_id.is_some() || self.agent_preset.is_some())
        {
            return Err(usage(
                "read-only Session commands cannot change creation settings",
            ));
        }
        if self.resume.is_some() && self.session_id.is_some() {
            return Err(usage("--resume and --session-id are mutually exclusive"));
        }
        if self.resume.is_some() && self.agent_preset.is_some() {
            return Err(usage("--resume and --agent-preset are mutually exclusive"));
        }

        Ok(())
    }
}

// Keep domain failures typed until an application has decided whether to show
// setup or convert the failure to the established process exit classification.
#[derive(Debug)]
pub(crate) enum HandleError {
    Session(SessionError),
    Application(RsiError),
}
impl From<RsiError> for HandleError {
    fn from(error: RsiError) -> Self {
        Self::Application(error)
    }
}
impl From<HandleError> for RsiError {
    fn from(error: HandleError) -> Self {
        match error {
            HandleError::Session(error) => Self::Boot(error.to_string()),
            HandleError::Application(error) => error,
        }
    }
}

pub(crate) async fn resolve_application_handle(
    application: &Arc<dyn SessionService>,
    workspace: &Arc<dyn rsi_workspace_protocol::WorkspaceRegistry>,
    session: SessionSelection,
) -> Result<Arc<dyn SessionHandle>, HandleError> {
    match session {
        SessionSelection::Fresh {
            cwd,
            session_id,
            agent_preset_id,
        } => {
            let session_id = session_id.map_or_else(generated_cli_session_id, Ok)?;
            let registered = register_session_directory(workspace.as_ref(), cwd).await?;
            application
                .create(CreateSession {
                    fork: None,
                    workspace_id: registered.id,
                    session_id,
                    agent_preset_id,
                })
                .await
                .map_err(HandleError::Session)
        }
        SessionSelection::Resume { session_id, cwd } => {
            let handle = application
                .attach(&session_id)
                .await
                .map_err(HandleError::Session)?;
            if let Some(cwd) = cwd {
                let header = handle
                    .header()
                    .await
                    .map_err(|error| RsiError::Run(error.to_string()))?;
                check_resume_workspace(&cwd, header.canonical_cwd()).await?;
            }
            Ok(handle)
        }
    }
}

async fn register_session_directory(
    workspace: &dyn rsi_workspace_protocol::WorkspaceRegistry,
    cwd: PathBuf,
) -> Result<rsi_workspace_protocol::WorkspaceRecord, HandleError> {
    let cwd = std::path::absolute(cwd).map_err(|e| RsiError::Boot(format!("workspace: {e}")))?;
    Ok(workspace
        .get_or_create(&cwd)
        .await
        .map_err(|e| RsiError::Boot(e.to_string()))?)
}

async fn check_resume_workspace(cwd: &std::path::Path, expected: &str) -> Result<()> {
    let canonical = tokio::fs::canonicalize(cwd)
        .await
        .map_err(|error| RsiError::Boot(format!("workspace: {error}")))?;
    let canonical = rsi_workspace_protocol::canonical_native_path(canonical);
    if canonical.to_str() != Some(expected) {
        return Err(RsiError::Boot(
            "--cwd does not match the durable Session workspace".into(),
        ));
    }
    Ok(())
}

pub(crate) const CLI_RENDER_CHANNEL_CAPACITY: usize = 32;
pub(crate) const TURN_COMPLETION_CHANNEL_CAPACITY: usize = 1;

#[derive(Debug)]
pub(crate) enum CliRenderMessage {
    Event(CliEvent),
    Observed { generation: u64, event: CliEvent },
    FinishLine,
}

#[derive(Debug)]
pub(crate) struct MessageTaskFinished {
    pub(crate) result: Result<TurnOutcome>,
    cancellation_requested: bool,
}

#[cfg(test)]
pub(crate) use rsi_client::submit_with_reconciliation;

#[derive(Debug)]
struct CliMessageSink {
    handle: Arc<dyn SessionHandle>,
    renderer: tokio::sync::mpsc::Sender<CliRenderMessage>,
    cancellation: CancellationToken,
    stopped: CancellationToken,
    work: ApplicationWork,
    observations: std::sync::Mutex<Option<session_cli::MessageObservations>>,
}
#[async_trait::async_trait]
impl rsi_client::MessageSink for CliMessageSink {
    async fn event(
        &self,
        event: rsi_client::MessageEvent,
    ) -> Result<(), rsi_client::MessageRunError> {
        use rsi_client::MessageEvent;
        let terminal = matches!(event, MessageEvent::Outcome { .. });
        let claimed = matches!(event, MessageEvent::Claimed { .. });
        if terminal {
            let observations = self
                .observations
                .lock()
                .expect("message observations poisoned")
                .take();
            if let Some(observations) = observations {
                observations.close().await;
            }
        }
        let event = match event {
            MessageEvent::Accepted(receipt) => CliEvent::Message {
                session_id: receipt.session_id,
                message_id: receipt.message_id,
                accepted_control_seq: receipt.accepted_control_seq,
            },
            MessageEvent::Claimed {
                session_id,
                message_id,
                turn_id,
                claimed_fact_seq,
            } => CliEvent::Turn {
                session_id,
                message_id,
                turn_id,
                claimed_fact_seq,
            },
            MessageEvent::Fact {
                session_id,
                fact,
                durable_seq,
            } => CliEvent::Fact {
                session_id,
                fact,
                durable_seq,
            },
            MessageEvent::Outcome {
                session_id,
                turn_id,
                outcome,
                durable_seq,
            } => CliEvent::Outcome {
                session_id,
                turn_id,
                outcome,
                durable_seq,
            },
        };
        send_cli_event(&self.renderer, &self.stopped, &self.cancellation, event)
            .await
            .map_err(|_| rsi_client::MessageRunError::SinkStopped)?;
        if claimed && !self.stopped.is_cancelled() && !self.cancellation.is_cancelled() {
            *self
                .observations
                .lock()
                .expect("message observations poisoned") =
                Some(session_cli::spawn_message_observations(
                    &self.handle,
                    &self.renderer,
                    &self.stopped,
                    &self.work,
                ));
        }
        if terminal {
            send_finish_line(&self.renderer, &self.stopped)
                .await
                .map_err(|_| rsi_client::MessageRunError::SinkStopped)?;
        }
        Ok(())
    }
}

pub(crate) async fn drive_application_turn(
    handle: Arc<dyn SessionHandle>,
    request: SubmitInput,
    cancellation: CancellationToken,
    rendering_stopped: CancellationToken,
    renderer: tokio::sync::mpsc::Sender<CliRenderMessage>,
    completion: tokio::sync::mpsc::Sender<MessageTaskFinished>,
    work: ApplicationWork,
) {
    let result = {
        let sink = CliMessageSink {
            handle: handle.clone(),
            renderer: renderer.clone(),
            cancellation: cancellation.clone(),
            stopped: rendering_stopped.clone(),
            work,
            observations: std::sync::Mutex::new(None),
        };
        rsi_client::drive_message(handle.as_ref(), request, &cancellation, &sink)
            .await
            .map_err(|error| RsiError::Run(error.to_string()))
    };
    let _ = completion
        .send(MessageTaskFinished {
            result,
            cancellation_requested: cancellation.is_cancelled(),
        })
        .await;
}

pub(crate) async fn send_cli_event(
    renderer: &tokio::sync::mpsc::Sender<CliRenderMessage>,
    rendering_stopped: &CancellationToken,
    turn_cancellation: &CancellationToken,
    event: CliEvent,
) -> Result<()> {
    if rendering_stopped.is_cancelled() {
        return Ok(());
    }
    let terminal = matches!(&event, CliEvent::Outcome { .. })
        || matches!(&event, CliEvent::Fact { fact, .. } if matches!(fact.body(), SessionFactBody::TurnTerminal { .. }));
    tokio::select! {
        biased;
        () = rendering_stopped.cancelled() => Ok(()),
        result = renderer.send(CliRenderMessage::Event(event)) => result
            .map_err(|_| RsiError::Run("terminal renderer stopped before the turn ended".into())),
        () = turn_cancellation.cancelled(), if !terminal => Ok(()),
    }
}

pub(crate) async fn send_finish_line(
    renderer: &tokio::sync::mpsc::Sender<CliRenderMessage>,
    rendering_stopped: &CancellationToken,
) -> Result<()> {
    if rendering_stopped.is_cancelled() {
        return Ok(());
    }
    tokio::select! {
        biased;
        () = rendering_stopped.cancelled() => Ok(()),
        result = renderer.send(CliRenderMessage::FinishLine) => result
            .map_err(|_| RsiError::Run("terminal renderer stopped before the turn ended".into())),
    }
}

#[derive(Debug, Default)]
pub(crate) struct CliRenderState {
    wrote_text: bool,
    text_ends_newline: bool,
    model_effect: Option<rsi_agent_session_protocol::EffectId>,
    model_settled: Option<rsi_agent_session_protocol::EffectId>,
    model_cursor: rsi_agent_session_protocol::ModelEventCursor,
    pending_model: Option<rsi_agent_turn_protocol::ObservedModel>,
}

impl CliRenderState {
    fn write(
        &mut self,
        stdout: &mut impl Write,
        stderr: &mut impl Write,
        output: OutputMode,
        event: &CliEvent,
    ) -> Result<()> {
        if output == OutputMode::Text {
            write_status_event(stderr, event)?;
            if let CliEvent::Fact { fact, .. } = event
                && let SessionFactBody::ModelStarted { effect_id, .. } = fact.body()
                && self.model_effect.as_ref() != Some(effect_id)
            {
                self.model_effect = Some(effect_id.clone());
                self.model_cursor = rsi_agent_session_protocol::ModelEventCursor::default();
                if self
                    .pending_model
                    .as_ref()
                    .is_some_and(|pending| &pending.effect_id == effect_id)
                    && let Some(snapshot) = self.pending_model.take()
                {
                    write_model_events(
                        stdout,
                        snapshot.prefix.events_after(&mut self.model_cursor),
                        &mut self.wrote_text,
                        &mut self.text_ends_newline,
                    )?;
                }
            }
            if let CliEvent::Model { snapshot } = event {
                if snapshot.purpose != rsi_agent_session_protocol::ModelEventPurpose::Conversation
                    || self.model_settled.as_ref() == Some(&snapshot.effect_id)
                    || !matches!(
                        snapshot.status,
                        rsi_agent_turn_protocol::ModelLiveStatus::Streaming
                    )
                {
                    return Ok(());
                }
                if self.model_effect.as_ref() != Some(&snapshot.effect_id) {
                    self.pending_model = Some(snapshot.clone());
                    return Ok(());
                }
                return write_model_events(
                    stdout,
                    snapshot.prefix.events_after(&mut self.model_cursor),
                    &mut self.wrote_text,
                    &mut self.text_ends_newline,
                );
            }
            if let CliEvent::Fact { fact, .. } = event
                && let SessionFactBody::ModelAttemptSettled {
                    effect_id,
                    purpose,
                    attempt,
                    ..
                } = fact.body()
                && *purpose == rsi_agent_session_protocol::ModelEventPurpose::Conversation
            {
                if self
                    .pending_model
                    .as_ref()
                    .is_some_and(|pending| &pending.effect_id == effect_id)
                {
                    self.pending_model = None;
                }
                if self.model_settled.as_ref() == Some(effect_id) {
                    return Ok(());
                }
                if self.model_effect.as_ref() != Some(effect_id) {
                    self.model_effect = Some(effect_id.clone());
                    self.model_cursor = rsi_agent_session_protocol::ModelEventCursor::default();
                }
                write_model_events(
                    stdout,
                    attempt.events_after(&mut self.model_cursor),
                    &mut self.wrote_text,
                    &mut self.text_ends_newline,
                )?;
                self.model_settled = Some(effect_id.clone());
                return Ok(());
            }
            if let CliEvent::Fact { fact, .. } = event
                && let SessionFactBody::TurnTerminal { turn_id, .. } = fact.body()
                && self
                    .pending_model
                    .as_ref()
                    .is_some_and(|pending| &pending.turn_id == turn_id)
            {
                self.pending_model = None;
            }
        }
        write_live_event(
            stdout,
            output,
            event,
            &mut self.wrote_text,
            &mut self.text_ends_newline,
        )
    }

    fn finish_line(&mut self, stdout: &mut impl Write, output: OutputMode) -> Result<()> {
        if output == OutputMode::Text && self.wrote_text && !self.text_ends_newline {
            writeln!(stdout)
                .and_then(|()| stdout.flush())
                .map_err(|error| RsiError::Run(format!("stdout write failed: {error}")))?;
            self.text_ends_newline = true;
        }
        Ok(())
    }
}

pub(crate) struct CliRenderer {
    finished: tokio::sync::oneshot::Receiver<Result<()>>,
    stop: CancellationToken,
}
impl Drop for CliRenderer {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

pub(crate) fn spawn_cli_renderer(
    output: OutputMode,
    mut receiver: tokio::sync::mpsc::Receiver<CliRenderMessage>,
    work: &ApplicationWork,
) -> CliRenderer {
    let (outcome, finished) = tokio::sync::oneshot::channel();
    let token = work.tasks.token();
    let stop = work.stop.child_token();
    let worker_stop = stop.clone();
    let runtime = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let _token = token;
        let mut renderer = CliRenderState::default();
        let result = (|| {
            #[cfg(unix)]
            let (mut stdout, mut stderr) = (
                work::Output::new(std::io::stdout(), worker_stop.clone()),
                work::Output::new(std::io::stderr(), worker_stop.clone()),
            );
            #[cfg(unix)]
            let (mut stdout, mut stderr) = (
                stdout
                    .as_mut()
                    .map_err(|error| RsiError::Run(format!("stdout: {error}")))?,
                stderr
                    .as_mut()
                    .map_err(|error| RsiError::Run(format!("stderr: {error}")))?,
            );
            #[cfg(not(unix))]
            let (mut stdout, mut stderr) = (std::io::stdout(), std::io::stderr());
            while let Some(message) = runtime.block_on(async {
                tokio::select! { biased;
                    () = worker_stop.cancelled() => None,
                    message = receiver.recv() => message,
                }
            }) {
                match message {
                    CliRenderMessage::Event(event) | CliRenderMessage::Observed { event, .. } => {
                        renderer.write(&mut stdout, &mut stderr, output, &event)?;
                    }
                    CliRenderMessage::FinishLine => renderer.finish_line(&mut stdout, output)?,
                }
            }
            Ok(())
        })();
        let _ = outcome.send(result);
    });
    CliRenderer { finished, stop }
}

pub(crate) async fn join_cli_renderer(mut renderer: CliRenderer) -> Result<()> {
    (&mut renderer.finished)
        .await
        .map_err(|_| RsiError::Run("terminal renderer panicked".into()))?
}

#[allow(clippy::too_many_lines)] // Keep signal, presentation and observer shutdown in one ownership scope.
pub(crate) async fn run_headless_application(
    application: Arc<dyn SessionService>,
    workspace: Arc<dyn rsi_workspace_protocol::WorkspaceRegistry>,
    media: Arc<dyn rsi_media_protocol::Media>,
    api: Option<Arc<dyn rsi_api_protocol::ApiClient>>,
    command: Command,
    work: ApplicationWork,
) -> u8 {
    let mut running = Box::pin(async {
        let has_task = command.stdin || command.positional.is_some();
        let task = match command.task(&work).await {
            Ok(task) => task,
            Err(error) => return report_error(&error),
        };
        let options = match command.options(task) {
            Ok(options) => options,
            Err(error) => return report_error(&error),
        };
        if let Some(api) = &api
            && let Err(error) = headless_commands::preflight(
                api.as_ref(),
                &options,
                command.extension.as_ref(),
                has_task,
            )
            .await
        {
            return report_error(&error);
        }
        let handle =
            match resolve_application_handle(&application, &workspace, options.session).await {
                Ok(handle) => handle,
                Err(error) => return report_error(&error.into()),
            };
        if let Some(extension) = &command.extension {
            let exit =
                headless_commands::run(extension, handle.as_ref(), options.output, &work).await;
            if exit != 0 || !has_task {
                return exit;
            }
        }
        let content =
            match headless_inputs(options.task, options.images, media.as_ref(), &work).await {
                Ok(content) => content,
                Err(error) => return report_error(&error),
            };
        let message_id = match options.message_id.map_or_else(generated_cli_message_id, Ok) {
            Ok(id) => id,
            Err(error) => return report_error(&error),
        };
        let content = match rsi_session_protocol::ValidatedSessionInput::try_from(content) {
            Ok(content) => content,
            Err(error) => return report_error(&session_cli::session_error(error)),
        };
        if let Some(permission) = options.permission
            && let Err(error) =
                headless_commands::select_permission(handle.as_ref(), permission).await
        {
            return report_error(&error);
        }
        let cancellation = CancellationToken::new();
        let signal = match arm_signal(cancellation.clone(), &work).await {
            Ok(signal) => signal,
            Err(error) => return report_error(&error),
        };
        let rendering_stopped = CancellationToken::new();
        let (renderer, render_receiver) = tokio::sync::mpsc::channel(CLI_RENDER_CHANNEL_CAPACITY);
        let render_task = spawn_cli_renderer(options.output, render_receiver, &work);
        let (completion, mut finished) =
            tokio::sync::mpsc::channel(TURN_COMPLETION_CHANNEL_CAPACITY);
        let turn_work = work.clone();
        let turn =
            tokio_util::task::AbortOnDropHandle::new(work.tasks.spawn(drive_application_turn(
                handle,
                SubmitInput {
                    origin: rsi_session_protocol::SubmissionOrigin::User,
                    attribution: None,
                    reasoning_effort: None,
                    delivery: rsi_agent_session_protocol::MessageDelivery::NextTurn,
                    message_id,
                    content,
                    model: options.model,
                    sandbox: options.sandbox,
                },
                cancellation.clone(),
                rendering_stopped.clone(),
                renderer,
                completion,
                turn_work,
            )));
        // A signal covers the whole presentation lifecycle: the producer can be
        // blocked on a full render queue, or the model can already be terminal.
        let mut graceful = Box::pin(async move {
            let completed = finished.recv().await;
            let flushed = join_cli_renderer(render_task).await;
            (completed, flushed)
        });
        let mut cancelled = false;
        let (completed, render_result) = tokio::select! { biased;
            () = cancellation.cancelled() => {
                cancelled = true;
                tokio::time::timeout(Duration::from_secs(1), &mut graceful).await
                    .unwrap_or_else(|_| {
                        turn.abort();
                        (None, Ok(()))
                    })
            },
            result = &mut graceful => result,
        };
        drop(graceful);
        rendering_stopped.cancel();
        let exit = if cancelled {
            130
        } else if let Err(error) = render_result {
            report_error(&error)
        } else if let Some(MessageTaskFinished {
            result,
            cancellation_requested,
            ..
        }) = completed
        {
            match result {
                Ok(outcome) => {
                    if !cancellation_requested {
                        report_terminal_diagnostic(&outcome);
                    }
                    if cancellation_requested {
                        130
                    } else {
                        u8::from(outcome != TurnOutcome::Completed)
                    }
                }
                Err(error) => report_error(&error),
            }
        } else {
            report_error(&RsiError::Run("turn worker exited".into()))
        };
        signal.abort();
        let _ = signal.await;
        let _ = turn.await;
        exit
    });
    tokio::select! { biased; () = work.stop.cancelled() => 0, exit = &mut running => exit }
}

async fn headless_inputs(
    task: String,
    images: Vec<PathBuf>,
    media: &dyn rsi_media_protocol::Media,
    work: &ApplicationWork,
) -> Result<Vec<MessageInput>> {
    let mut content = vec![MessageInput::Text { text: task }];
    for source in load_cli_images(images, work).await? {
        let media = media
            .import_image(source)
            .await
            .map_err(|error| RsiError::Run(format!("image upload: {error}")))?;
        content.push(MessageInput::Image {
            media,
            presentation: None,
        });
    }
    Ok(content)
}

pub(crate) fn generated_cli_session_id() -> Result<SessionId> {
    let mut entropy = [0_u8; 16];
    getrandom::fill(&mut entropy)
        .map_err(|error| RsiError::Boot(format!("OS entropy failed: {error}")))?;
    SessionId::new(format!("session-{:032x}", u128::from_le_bytes(entropy)))
        .map_err(|error| RsiError::Boot(error.to_string()))
}

pub(crate) fn generated_cli_message_id() -> Result<MessageId> {
    let mut entropy = [0_u8; 16];
    getrandom::fill(&mut entropy)
        .map_err(|error| RsiError::Boot(format!("OS entropy failed: {error}")))?;
    MessageId::new(format!("message-{:032x}", u128::from_le_bytes(entropy)))
        .map_err(|error| RsiError::Boot(error.to_string()))
}

pub(crate) const MAXIMUM_CLI_IMAGE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) async fn load_cli_images(
    paths: Vec<PathBuf>,
    work: &ApplicationWork,
) -> Result<Vec<bytes::Bytes>> {
    if paths.len().saturating_add(1) > MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS {
        return Err(usage(format!(
            "one message may contain at most {} images alongside its task",
            MAXIMUM_AGENT_MESSAGE_CONTENT_BLOCKS.saturating_sub(1)
        )));
    }
    let token = work.tasks.token();
    tokio::task::spawn_blocking(move || {
        let _token = token;
        read_cli_images(paths)
    })
    .await
    .map_err(|error| RsiError::Boot(format!("image input worker failed: {error}")))?
}

pub(crate) fn read_cli_images(paths: Vec<PathBuf>) -> Result<Vec<bytes::Bytes>> {
    let mut total = 0_usize;
    let mut images = Vec::with_capacity(paths.len());
    for path in paths {
        let file = open_cli_image(&path).map_err(|error| {
            RsiError::Boot(format!(
                "image `{}` cannot be opened: {error}",
                path.display()
            ))
        })?;
        let metadata = file.metadata().map_err(|error| {
            RsiError::Boot(format!(
                "image `{}` metadata is unavailable: {error}",
                path.display()
            ))
        })?;
        if !metadata.is_file() {
            return Err(usage(format!(
                "image `{}` is not a regular file",
                path.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsFd as _;
            let flags = rustix::fs::fcntl_getfl(file.as_fd()).map_err(|error| {
                RsiError::Boot(format!(
                    "image `{}` flags are unavailable: {error}",
                    path.display()
                ))
            })?;
            rustix::fs::fcntl_setfl(file.as_fd(), flags & !rustix::fs::OFlags::NONBLOCK).map_err(
                |error| {
                    RsiError::Boot(format!(
                        "image `{}` blocking mode cannot be restored: {error}",
                        path.display()
                    ))
                },
            )?;
        }
        let remaining = MAXIMUM_CLI_IMAGE_BYTES.saturating_sub(total);
        if metadata.len() > u64::try_from(remaining).unwrap_or(u64::MAX) {
            return Err(usage(format!(
                "input images exceed {MAXIMUM_CLI_IMAGE_BYTES} aggregate bytes"
            )));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(remaining));
        file.take(
            u64::try_from(remaining)
                .unwrap_or(u64::MAX)
                .saturating_add(1),
        )
        .read_to_end(&mut bytes)
        .map_err(|error| {
            RsiError::Boot(format!(
                "image `{}` cannot be read: {error}",
                path.display()
            ))
        })?;
        if bytes.is_empty() {
            return Err(usage(format!("image `{}` is empty", path.display())));
        }
        if bytes.len() > remaining {
            return Err(usage(format!(
                "input images exceed {MAXIMUM_CLI_IMAGE_BYTES} aggregate bytes"
            )));
        }
        total = total
            .checked_add(bytes.len())
            .ok_or_else(|| usage("input image byte total overflowed"))?;
        images.push(bytes.into());
    }
    Ok(images)
}

pub(crate) fn open_cli_image(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    options.open(path)
}

#[derive(Debug)]
pub(crate) enum SessionInput {
    Line(String),
    TooLarge,
    InvalidUtf8,
    Error(String),
    Eof,
}

pub(crate) const SESSION_INPUT_CHANNEL_CAPACITY: usize = 1;

#[cfg(test)]
pub(crate) fn spawn_session_input_reader(
    mut reader: impl std::io::BufRead + Send + 'static,
) -> tokio::sync::mpsc::Receiver<SessionInput> {
    let (sender, receiver) = tokio::sync::mpsc::channel(SESSION_INPUT_CHANNEL_CAPACITY);
    std::thread::spawn(move || forward_session_input(&mut reader, &sender));
    receiver
}

pub(crate) fn forward_session_input(
    reader: &mut impl std::io::BufRead,
    sender: &tokio::sync::mpsc::Sender<SessionInput>,
) {
    loop {
        let input = read_bounded_stdin_line(reader);
        let terminal = matches!(input, SessionInput::Eof | SessionInput::Error(_));
        if sender.blocking_send(input).is_err() || terminal {
            break;
        }
    }
}

pub(crate) fn read_bounded_stdin_line(reader: &mut impl std::io::BufRead) -> SessionInput {
    let mut bytes = Vec::new();
    let mut oversized = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return SessionInput::Error(error.to_string()),
        };
        if available.is_empty() {
            if bytes.is_empty() && !oversized {
                return SessionInput::Eof;
            }
            break;
        }
        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if !oversized {
            if bytes.len().saturating_add(consumed) > MAXIMUM_TURN_TEXT_BYTES + 1 {
                oversized = true;
                bytes.clear();
            } else {
                bytes.extend_from_slice(&available[..consumed]);
            }
        }
        let ended = available[..consumed].last() == Some(&b'\n');
        reader.consume(consumed);
        if ended {
            break;
        }
    }
    if oversized {
        return SessionInput::TooLarge;
    }
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes.pop();
    }
    String::from_utf8(bytes).map_or(SessionInput::InvalidUtf8, SessionInput::Line)
}

pub(crate) async fn arm_signal(
    cancellation: CancellationToken,
    work: &ApplicationWork,
) -> Result<JoinHandle<()>> {
    let (armed_tx, armed_rx) = tokio::sync::oneshot::channel();
    let stop = work.stop.clone();
    let task = work.tasks.spawn(async move {
        let mut signal = Box::pin(tokio::signal::ctrl_c());
        let initial = std::future::poll_fn(|context| {
            Poll::Ready(match signal.as_mut().poll(context) {
                Poll::Ready(result) => Some(result),
                Poll::Pending => None,
            })
        })
        .await;
        match initial {
            Some(Ok(())) => {
                cancellation.cancel();
                let _ignored = armed_tx.send(Ok(()));
            }
            Some(Err(error)) => {
                let _ignored = armed_tx.send(Err(error));
            }
            None => {
                let _ignored = armed_tx.send(Ok(()));
                tokio::select! { biased; () = stop.cancelled() => {}, result = signal => if result.is_ok() { cancellation.cancel(); } }
            }
        }
    });
    armed_rx
        .await
        .map_err(|_| RsiError::Boot("SIGINT listener exited before registration".into()))?
        .map_err(|error| RsiError::Boot(format!("failed to register SIGINT listener: {error}")))?;
    Ok(task)
}

pub(crate) fn report_terminal_diagnostic(outcome: &TurnOutcome) {
    match outcome {
        TurnOutcome::Blocked => eprintln!("Model request blocked."),
        TurnOutcome::Failed { code, message }
        | TurnOutcome::PartialFailed { code, message, .. } => eprintln!("{code}: {message}"),
        TurnOutcome::Interrupted { reason, .. } => eprintln!("interrupted: {reason}"),
        TurnOutcome::MaxTokens => eprintln!("max_tokens: model output reached its token limit"),
        TurnOutcome::Completed | TurnOutcome::Cancelled => {}
    }
}

pub(crate) fn write_live_event(
    stdout: &mut impl Write,
    mode: OutputMode,
    event: &CliEvent,
    wrote_text: &mut bool,
    text_ends_newline: &mut bool,
) -> Result<()> {
    match mode {
        OutputMode::Jsonl => write_jsonl_event(stdout, event),
        OutputMode::Text => write_text_event(stdout, event, wrote_text, text_ends_newline),
    }
}

pub(crate) fn write_jsonl_event(stdout: &mut impl Write, event: &CliEvent) -> Result<()> {
    if let CliEvent::Model { snapshot } = event {
        for page in snapshot.pages() {
            serde_json::to_writer(
                &mut *stdout,
                &serde_json::json!({"version":JSONL_VERSION,"type":"model","data":page}),
            )
            .map_err(|error| RsiError::Run(error.to_string()))?;
            stdout
                .write_all(b"\n")
                .map_err(|error| stdout_write_error(&error))?;
        }
        return stdout.flush().map_err(|error| stdout_write_error(&error));
    }
    let line = event
        .json_line()
        .map_err(|error| RsiError::Run(error.to_string()))?;
    stdout
        .write_all(line.as_bytes())
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .map_err(|error| stdout_write_error(&error))
}

pub(crate) fn write_text_event(
    stdout: &mut impl Write,
    event: &CliEvent,
    wrote_text: &mut bool,
    text_ends_newline: &mut bool,
) -> Result<()> {
    if let CliEvent::Notice { kind, value } = event
        && is_query_result(kind)
    {
        let text = serde_json::to_string_pretty(value)
            .map_err(|error| RsiError::Run(error.to_string()))?;
        if *wrote_text && !*text_ends_newline {
            write_text_delta(stdout, "\n", wrote_text, text_ends_newline)?;
        }
        write_text_delta(stdout, &text, wrote_text, text_ends_newline)?;
        return write_text_delta(stdout, "\n", wrote_text, text_ends_newline);
    }
    let CliEvent::Fact { fact, .. } = event else {
        return Ok(());
    };
    match fact.body() {
        SessionFactBody::ModelAttemptSettled {
            purpose: rsi_agent_session_protocol::ModelEventPurpose::Conversation,
            attempt,
            ..
        } => write_model_events(stdout, attempt.events(), wrote_text, text_ends_newline),
        SessionFactBody::ToolResult { result, .. } => {
            for content in &result.content {
                if let ToolContent::Image { media } = content {
                    write_media_reference(
                        stdout,
                        media.id().as_str(),
                        wrote_text,
                        text_ends_newline,
                    )?;
                }
            }
            Ok(())
        }
        SessionFactBody::ImageOutput { media, .. } => {
            write_media_reference(stdout, media.id().as_str(), wrote_text, text_ends_newline)
        }
        _ => Ok(()),
    }
}

pub use rsi_terminal_ui::terminal_text;

fn write_status_event(stderr: &mut impl Write, event: &CliEvent) -> Result<()> {
    let text = match event {
        CliEvent::Notice { kind, .. } if is_query_result(kind) => return Ok(()),
        CliEvent::Control { .. } | CliEvent::Projections { .. } | CliEvent::Model { .. } => {
            return Ok(());
        }
        CliEvent::Interactions { snapshot } => format!(
            "interactions: {}",
            serde_json::to_string(snapshot).map_err(|error| RsiError::Run(error.to_string()))?
        ),
        CliEvent::Notice { kind, value } => format!("{kind}: {value}"),
        CliEvent::Message {
            message_id,
            accepted_control_seq,
            ..
        } => format!("accepted: {message_id} (control {accepted_control_seq})"),
        CliEvent::Turn { turn_id, .. } => format!("turn: {turn_id}"),
        CliEvent::Outcome { outcome, .. } => format!("outcome: {outcome:?}"),
        CliEvent::Fact { fact, .. } => match fact.body() {
            SessionFactBody::ToolIntent {
                name, arguments, ..
            } => format!("tool {name}: {}", **arguments),
            SessionFactBody::ToolResult { result, .. } => result
                .content
                .iter()
                .filter_map(|content| match content {
                    ToolContent::Text { text } => Some(text.as_str()),
                    ToolContent::Image { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return Ok(()),
        },
    };
    writeln!(stderr, "{}", terminal_text(&text))
        .and_then(|()| stderr.flush())
        .map_err(|error| RsiError::Run(format!("stderr write failed: {error}")))
}

fn is_query_result(kind: &str) -> bool {
    matches!(
        kind,
        "sessions"
            | "session_maintenance"
            | "history"
            | "inspection"
            | "output"
            | "approvals"
            | "questions"
            | "commands"
            | "command_result"
    )
}

pub(crate) fn write_text_delta(
    stdout: &mut impl Write,
    text: &str,
    wrote_text: &mut bool,
    text_ends_newline: &mut bool,
) -> Result<()> {
    stdout
        .write_all(terminal_text(text).as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|error| stdout_write_error(&error))?;
    *wrote_text = true;
    *text_ends_newline = text.ends_with('\n');
    Ok(())
}

pub(crate) fn write_media_reference(
    stdout: &mut impl Write,
    media_id: &str,
    wrote_text: &mut bool,
    text_ends_newline: &mut bool,
) -> Result<()> {
    if *wrote_text && !*text_ends_newline {
        stdout
            .write_all(b"\n")
            .map_err(|error| stdout_write_error(&error))?;
    }
    writeln!(stdout, "media:{media_id}")
        .and_then(|()| stdout.flush())
        .map_err(|error| stdout_write_error(&error))?;
    *wrote_text = true;
    *text_ends_newline = true;
    Ok(())
}

pub(crate) fn stdout_write_error(error: &std::io::Error) -> RsiError {
    RsiError::Run(format!("stdout write failed: {error}"))
}

/// Writes and flushes one plain launcher or terminal line.
pub fn write_text_line(value: &str) -> Result<()> {
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    writeln!(stdout, "{value}")
        .and_then(|()| stdout.flush())
        .map_err(|error| stdout_write_error(&error))
}

pub(crate) fn report_error(error: &RsiError) -> u8 {
    eprintln!("error: {error}");
    error.exit_code()
}

macro_rules! application_diagnostics {
    ($($factory:ty),* $(,)?) => {$ (
        impl rsi_application::ApplicationDiagnostic for $factory {
            fn take_diagnostic(&self) -> Option<RsiError> { <$factory>::take_diagnostic(self) }
        }
    )*};
}
application_diagnostics!(
    CliFactory,
    HeadlessFactory,
    TuiFactory,
    DevicesFactory,
    InspectorFactory,
    NativeAddonsFactory
);

fn write_model_events(
    stdout: &mut impl Write,
    events: impl Iterator<Item = rsi_agent_session_protocol::Result<(u64, LanguageEvent)>>,
    wrote_text: &mut bool,
    text_ends_newline: &mut bool,
) -> Result<()> {
    for event in events {
        let (_, event) = event.map_err(|error| RsiError::Run(error.to_string()))?;
        if let LanguageEvent::ContentDelta {
            delta: ContentDelta::Text(text),
            ..
        } = event
        {
            write_text_delta(stdout, &text, wrote_text, text_ends_newline)?;
        }
    }
    Ok(())
}

fn parse_maintenance(argument: &str, value: String) -> Result<MaintenanceCommand> {
    if argument.starts_with("--cas-gc") {
        if value.len() > 4096 {
            return Err(usage("CAS collection request exceeds 4096 bytes"));
        }
        let operation = match argument {
            "--cas-gc-preview" => {
                let limit = value
                    .parse::<usize>()
                    .map_err(|_| usage("expected CAS preview limit"))?;
                if !(1..=256).contains(&limit) {
                    return Err(usage("CAS preview limit must be 1..=256"));
                }
                MaintenanceCommand::CasPreview(limit)
            }
            "--cas-gc-status" => {
                SessionId::new(&value).map_err(|e| usage(e.to_string()))?;
                MaintenanceCommand::CasStatus(value)
            }
            _ => {
                let request: rsi_agent_store_protocol::CasGcRequest =
                    serde_json::from_str(&value).map_err(|e| usage(e.to_string()))?;
                request.validate().map_err(|e| usage(e.to_string()))?;
                MaintenanceCommand::CasCollect(request)
            }
        };
        Ok(operation)
    } else {
        if value.len() > 256 * 1024 {
            return Err(usage("purge request exceeds 256 KiB"));
        }
        let operation = if argument == "--purge-status" {
            SessionId::new(&value).map_err(|e| usage(e.to_string()))?;
            MaintenanceCommand::Status(value)
        } else {
            let request: rsi_agent_store_protocol::PurgeRequest =
                serde_json::from_str(&value).map_err(|e| usage(e.to_string()))?;
            request.validate().map_err(|e| usage(e.to_string()))?;
            if argument == "--purge" {
                MaintenanceCommand::Purge(request)
            } else {
                MaintenanceCommand::Preview(request)
            }
        };
        Ok(operation)
    }
}
