//! The controller lease is held only by its opener. A registry receipt stores a weak reference.
use super::{
    Arc, LocalSessionHandle, Operation, PtyError, Reply, Result, Terminals, creation,
    credential_device, settle_keyed, unavailable,
};
use rsi_agent_session_protocol::SessionPermission;
use rsi_execution::{ExecutionCoordinates, ExecutionLease};
use rsi_pty_protocol::{AGENT_ATTACHMENT, InputReceipt, Terminal};
use rsi_sandbox::SandboxMode;
use rsi_session_protocol::terminal::{AgentRequest, AgentTerminal, TerminalOutputStream};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(super) struct Authority {
    owner: Arc<LocalSessionHandle>,
    coordinates: ExecutionCoordinates,
    ceiling: SandboxMode,
    stopped: CancellationToken,
}

#[derive(Debug)]
struct Controller {
    authority: Arc<Authority>,
    held: creation::Held,
}

pub(super) fn check_sandbox(actual: SandboxMode, ceiling: SandboxMode) -> Result<()> {
    if SessionPermission::narrower_sandbox(actual, ceiling) != actual {
        return Err(unavailable("terminal exceeds the Agent sandbox"));
    }
    Ok(())
}

impl Authority {
    fn active(&self) -> Result<()> {
        if self.stopped.is_cancelled() || self.owner.services.projection_stopped.is_cancelled() {
            return Err(unavailable("terminal executor is no longer active"));
        }
        self.owner.lifecycle.check()?;
        Ok(())
    }

    async fn authorize(
        &self,
        actual: SandboxMode,
        returning: bool,
    ) -> Result<Option<ExecutionLease>> {
        self.active()?;
        let lease = self.owner.execution_lease()?;
        if !returning && actual == SandboxMode::ReadOnly {
            return Ok(lease);
        }
        let header = self.owner.header_snapshot().await?;
        if returning
            && self
                .owner
                .validate_workspace(&header, lease.as_ref())
                .await?
                != self.coordinates
        {
            return Err(unavailable("terminal working directory changed"));
        }
        if actual != SandboxMode::ReadOnly {
            check_sandbox(
                actual,
                self.owner.agent_ceiling(self.ceiling, &header).await?,
            )?;
        }
        self.active()?;
        Ok(lease)
    }
}

impl LocalSessionHandle {
    pub(super) async fn agent_ceiling(
        &self,
        requested: SandboxMode,
        header: &rsi_agent_session_protocol::SessionHeader,
    ) -> Result<SandboxMode> {
        if requested == SandboxMode::ReadOnly {
            return Ok(requested);
        }
        let selected = self
            .persisted_permission()
            .await?
            .map_or(header.settings().sandbox(), |s| s.sandbox);
        Ok(SessionPermission::narrower_sandbox(
            requested,
            SessionPermission::bounded_sandbox(header, selected),
        ))
    }

    pub(crate) async fn open_agent_shell(
        self: Arc<Self>,
        request: AgentRequest,
    ) -> Result<Box<dyn AgentTerminal>> {
        request.validate()?;
        let AgentRequest {
            key,
            shell,
            size,
            title,
            sandbox,
            stopped,
        } = request;
        let guards = (self.admit_mutation()?, self.begin_activity()?);
        let terminals = self
            .services
            .terminals
            .clone()
            .ok_or_else(|| unavailable("terminal provider is absent"))?;
        if stopped.is_cancelled() || self.services.projection_stopped.is_cancelled() {
            return Err(unavailable("terminal executor is no longer active"));
        }
        let title = Some(title);
        let (shell, launch, coordinates) = self
            .prepare_terminal(
                &terminals,
                size,
                shell.as_deref(),
                super::TerminalCaller::Agent(sandbox),
            )
            .await?;
        let identity = (
            self.session_id.clone(),
            credential_device(&self.origin)?.cloned(),
            key,
        );
        let authority = Arc::new(Authority {
            owner: self,
            coordinates,
            ceiling: sandbox,
            stopped,
        });
        settle_keyed(guards, async move {
            authority.active()?;
            let Reply::Attached(attachment) = terminals
                .create_keyed(
                    identity,
                    size,
                    shell,
                    title,
                    launch,
                    Some(Arc::downgrade(&authority)),
                )
                .await?
            else {
                return Err(PtyError::OutcomeUnknown.into());
            };
            let scope = terminals
                .existing_scope(&authority.owner.session_id)?
                .ok_or(super::SessionError::TerminalKeyRetired)?;
            let held = creation::Held { scope, attachment };
            authority.active()?;
            check_sandbox(held.attachment.terminal.sandbox, authority.ceiling)?;
            terminals.agent_opened.notify_waiters();
            Ok(Box::new(Controller { authority, held }) as Box<dyn AgentTerminal>)
        })
        .await
    }

    pub(crate) fn agent_terminal_openings(
        &self,
    ) -> Result<rsi_session_protocol::terminal::AgentTerminalStream> {
        let terminals = self
            .services
            .terminals
            .clone()
            .ok_or_else(|| super::SessionError::NotFound("Agent terminals".into()))?;
        let owner = self.clone();
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let opened = terminals.agent_opened.notified();
                let shells = {
                    let _admission = owner.admit()?;
                    terminals.agent_shells(&owner)?
                };
                if !shells.is_empty() {
                    yield shells;
                }
                tokio::select! {
                    () = owner.services.projection_stopped.cancelled() => break,
                    () = opened => {},
                }
            }
        }))
    }
}

impl Terminals {
    fn agent_shells(
        &self,
        owner: &LocalSessionHandle,
    ) -> Result<Vec<rsi_session_protocol::terminal::AgentShell>> {
        use rsi_session_protocol::terminal::{AgentShell, Phase};

        let principal = credential_device(&owner.origin)?;
        let state = self.running()?;
        let Some(entry) = state.scopes.get(&owner.session_id) else {
            return Ok(Vec::new());
        };
        let mut rows = Vec::new();
        for ((_, device, key), receipt) in state.session_creations(&owner.session_id) {
            let creation::Receipt::Issued {
                shell,
                title: Some(title),
                agent: Some(agent),
                attachment,
                ..
            } = receipt
            else {
                continue;
            };
            if device.as_ref() != principal
                || agent
                    .upgrade()
                    .is_none_or(|authority| authority.active().is_err())
                || entry.scope.phase(&attachment.terminal.id)? != Some(Phase::Running)
            {
                continue;
            }
            rows.push(AgentShell {
                key: key.clone(),
                id: attachment.terminal.id.clone(),
                title: title.clone(),
                shell: shell.clone(),
            });
        }
        Ok(rows)
    }

    pub(super) async fn authorize_return(
        &self,
        session: &super::SessionId,
        terminal: &str,
    ) -> Result<Option<ExecutionLease>> {
        let (authority, actual) = self
            .running()?
            .session_creations(session)
            .find_map(|(_, receipt)| {
                if let creation::Receipt::Issued {
                    attachment,
                    agent: Some(agent),
                    ..
                } = receipt
                    && attachment.terminal.id == terminal
                {
                    Some((agent.upgrade()?, attachment.terminal.sandbox))
                } else {
                    None
                }
            })
            .ok_or_else(|| unavailable("no live Agent controls this terminal"))?;
        let _admission = authority.owner.admit_mutation()?;
        authority.authorize(actual, true).await
    }
}

#[async_trait::async_trait]
impl AgentTerminal for Controller {
    fn status(&self) -> Result<Terminal> {
        self.authority.active()?;
        Ok(self.held.scope.status(&self.held.attachment.terminal.id)?)
    }

    fn output(&self) -> TerminalOutputStream {
        use futures_util::StreamExt as _;
        let page = &self.held.attachment;
        let output = self.held.scope.output(
            page.terminal.id.clone(),
            page.id.clone(),
            page.stream_epoch,
            0,
            false,
        );
        Box::pin(
            output
                .take_until(self.authority.stopped.clone().cancelled_owned())
                .map(|item| item.map_err(Into::into)),
        )
    }

    async fn input(&self, epoch: u64, sequence: u64, bytes: Vec<u8>) -> Result<InputReceipt> {
        let terminal = &self.held.attachment.terminal;
        let owner = &self.authority.owner;
        let _admission = owner.admit_mutation()?;
        let _activity = owner.begin_activity()?;
        let lease = self.authority.authorize(terminal.sandbox, false).await?;
        let operation = Operation::Input {
            terminal: terminal.id.clone(),
            attachment: AGENT_ATTACHMENT.into(),
            epoch,
            sequence,
            bytes,
        };
        let reply = match lease {
            Some(lease) => self.held.scope.execute_with(operation, lease).await?,
            None => self.held.scope.execute(operation).await?,
        };
        let Reply::Input(receipt) = reply else {
            return Err(PtyError::OutcomeUnknown.into());
        };
        Ok(receipt)
    }
}
