use super::{
    Operation, PtyError, Reply, Result, SessionError, SessionId, TerminalLaunch, Terminals,
};
use rsi_session_protocol::terminal::{Attachment, Phase, Size};

pub(super) type Identity = (SessionId, Option<rsi_api_protocol::DeviceId>, String);

#[derive(Debug)]
pub(super) enum Receipt {
    Reserved {
        size: Size,
        shell: String,
    },
    Issued {
        size: Size,
        shell: String,
        title: Option<String>,
        agent: Option<std::sync::Weak<super::agent::Authority>>,
        attachment: Attachment,
    },
    ClosingAllocation,
    Retired {
        cleanup: Option<String>,
    },
}
impl Receipt {
    fn retired(&self) -> bool {
        matches!(self, Self::ClosingAllocation | Self::Retired { .. })
    }
    fn retire(&mut self) {
        match self {
            Self::Reserved { .. } => *self = Self::ClosingAllocation,
            Self::Issued { attachment, .. } => {
                *self = Self::Retired {
                    cleanup: Some(std::mem::take(&mut attachment.terminal.id)),
                };
            }
            Self::ClosingAllocation | Self::Retired { .. } => {}
        }
    }
}
// Request validation already checked the trimmed title's content and length.
fn trimmed_title(title: String) -> String {
    let trimmed = title.trim();
    if trimmed.len() == title.len() {
        title
    } else {
        trimmed.to_owned()
    }
}

impl super::Registry {
    pub(super) fn session_creations<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> impl Iterator<Item = (&'a Identity, &'a Receipt)> {
        self.creations
            .range((session.clone(), None, String::new())..)
            .take_while(move |((id, _, _), _)| id == session)
    }

    fn reserve_creation(
        &mut self,
        identity: &Identity,
        size: Size,
        shell: &str,
    ) -> Result<Option<Attachment>> {
        rsi_counters::observe!(Budgets);
        Ok(match self.creations.get(identity) {
            Some(Receipt::ClosingAllocation | Receipt::Retired { .. }) => {
                return Err(SessionError::TerminalKeyRetired);
            }
            Some(
                Receipt::Reserved {
                    size: initial,
                    shell: initial_shell,
                    ..
                }
                | Receipt::Issued {
                    size: initial,
                    shell: initial_shell,
                    ..
                },
            ) if *initial != size || initial_shell != shell => {
                return Err(PtyError::Invalid(
                    "terminal creation key has different initial dimensions or shell".into(),
                )
                .into());
            }
            Some(Receipt::Reserved { .. }) => return Err(PtyError::OutcomeUnknown.into()),
            Some(Receipt::Issued { attachment, .. }) => Some(attachment.clone()),
            None => {
                self.insert_creation(
                    identity.clone(),
                    Receipt::Reserved {
                        size,
                        shell: shell.to_owned(),
                    },
                )?;
                None
            }
        })
    }
    fn insert_creation(&mut self, identity: Identity, receipt: Receipt) -> Result<()> {
        if rsi_counters::observe!(Budgets, self.creations.len() >= 8192)
            && !self.creations.contains_key(&identity)
        {
            return Err(PtyError::Capacity.into());
        }
        self.creations.insert(identity, receipt);
        Ok(())
    }
}
#[derive(Debug)]
pub(super) struct Held {
    pub(super) scope: std::sync::Arc<dyn rsi_pty_protocol::PtyScope>,
    pub(super) attachment: Attachment,
}
impl rsi_session_protocol::terminal::AttachmentLease for Held {
    fn receipt(&self) -> &Attachment {
        &self.attachment
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        self.scope
            .release_attachment(&self.attachment.terminal.id, &self.attachment.id);
    }
}

impl Terminals {
    pub(super) async fn bindings(
        &self,
        session: &SessionId,
        owner: Option<&rsi_api_protocol::DeviceId>,
    ) -> Result<Vec<rsi_session_protocol::terminal::Binding>> {
        let Reply::List(live) = self.operate(session, Operation::List, None).await? else {
            return Err(PtyError::OutcomeUnknown.into());
        };
        rsi_counters::observe!(Locking);
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(state
            .session_creations(session)
            .filter(|((_, principal, _), _)| principal.as_ref() == owner)
            .filter_map(|((_, _, key), receipt)| {
                let Receipt::Issued {
                    shell,
                    title,
                    attachment,
                    ..
                } = receipt
                else {
                    return None;
                };
                let terminal = live
                    .iter()
                    .find(|row| row.id == attachment.terminal.id)?
                    .clone();
                Some(rsi_session_protocol::terminal::Binding {
                    key: key.clone(),
                    shell: shell.clone(),
                    title: title.clone(),
                    terminal,
                })
            })
            .collect())
    }
    pub(super) async fn wait_key_closed(&self, identity: Identity) -> Result<()> {
        loop {
            // notify_waiters observes this registration even before its first poll.
            let changed = self.changed.notified();
            let (scope, terminal) = {
                let state = self.running()?;
                let Some(Receipt::Issued { attachment, .. }) = state.creations.get(&identity)
                else {
                    return Ok(());
                };
                let Some(entry) = state.scopes.get(&identity.0) else {
                    return Ok(());
                };
                (entry.scope.clone(), attachment.terminal.id.clone())
            };
            if scope.phase(&terminal)?.is_none() {
                return Ok(());
            }
            changed.await;
        }
    }
    pub(super) async fn create_keyed(
        &self,
        identity: Identity,
        size: Size,
        shell: String,
        title: Option<String>,
        launch: TerminalLaunch,
        agent: Option<std::sync::Weak<super::agent::Authority>>,
    ) -> Result<Reply> {
        let scope = {
            let mut state = self.running()?;
            let prior = state.creations.get(&identity);
            if prior.is_some_and(Receipt::retired) {
                return Err(SessionError::TerminalKeyRetired);
            }
            let new_key = prior.is_none();
            self.scope_locked(&mut state, &identity.0, new_key)?
                .ok_or(SessionError::TerminalKeyRetired)?
        };
        rsi_counters::observe!(Locking);
        let _mutation = scope.entry.mutation.lock().await;
        rsi_counters::observe!(Locking);
        let prior = {
            let mut state = self.running()?;
            if let Some(existing) = state.creations.get(&identity)
                && (agent.is_some() || matches!(existing, Receipt::Issued { agent: Some(_), .. }))
            {
                return Err(SessionError::TerminalKeyRetired);
            }
            state.reserve_creation(&identity, size, &shell)?
        };
        if let Some(issued) = prior {
            if matches!(
                scope.entry.scope.phase(&issued.terminal.id)?,
                Some(Phase::Running)
            ) && !self
                .running()?
                .creations
                .get(&identity)
                .is_some_and(Receipt::retired)
            {
                return Ok(Reply::Attached(issued));
            }
            return Err(SessionError::TerminalKeyRetired);
        }
        let creator = if agent.is_some() {
            rsi_pty_protocol::Creator::Agent
        } else {
            rsi_pty_protocol::Creator::Manual
        };
        let result = match launch {
            TerminalLaunch::Native(spec) => scope.entry.scope.create(spec, creator).await,
            TerminalLaunch::Execution(spec) => {
                scope.entry.scope.create_execution(spec, creator).await
            }
        };
        rsi_counters::observe!(Locking);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let receipt = state
            .creations
            .get_mut(&identity)
            .expect("allocation owns its reservation");
        match result {
            Ok(issued) if receipt.retired() => {
                *receipt = Receipt::Retired {
                    cleanup: Some(issued.terminal.id),
                };
                Err(SessionError::TerminalKeyRetired)
            }
            Ok(issued) => {
                *receipt = Receipt::Issued {
                    size,
                    shell,
                    title: title.map(trimmed_title),
                    agent,
                    attachment: issued.clone(),
                };
                Ok(Reply::Attached(issued))
            }
            Err(error) => {
                if error != PtyError::OutcomeUnknown {
                    if receipt.retired() {
                        *receipt = Receipt::Retired { cleanup: None };
                    } else {
                        state.creations.remove(&identity);
                    }
                }
                Err(error.into())
            }
        }
    }
    pub(super) async fn rename_keyed(&self, identity: Identity, title: String) -> Result<Reply> {
        let (scope, terminal_id) = {
            let mut state = self.running()?;
            let terminal_id = match state.creations.get(&identity) {
                Some(Receipt::ClosingAllocation | Receipt::Retired { .. }) => {
                    return Err(SessionError::TerminalKeyRetired);
                }
                Some(Receipt::Issued { attachment, .. }) => attachment.terminal.id.clone(),
                Some(Receipt::Reserved { .. }) | None => {
                    return Err(super::unavailable("live terminal key is unavailable"));
                }
            };
            let scope = self
                .scope_locked(&mut state, &identity.0, false)?
                .ok_or(SessionError::TerminalKeyRetired)?;
            (scope, terminal_id)
        };
        rsi_counters::observe!(Locking);
        let _mutation = scope.entry.mutation.lock().await;
        if scope.entry.scope.phase(&terminal_id)?.is_none() {
            return Err(SessionError::TerminalKeyRetired);
        }
        {
            let mut state = self.running()?;
            match state.creations.get_mut(&identity) {
                Some(Receipt::Issued {
                    title: stored,
                    attachment,
                    ..
                }) if attachment.terminal.id == terminal_id => {
                    *stored = Some(trimmed_title(title));
                }
                Some(Receipt::ClosingAllocation | Receipt::Retired { .. }) => {
                    return Err(SessionError::TerminalKeyRetired);
                }
                _ => return Err(super::unavailable("live terminal key is unavailable")),
            }
        }
        Ok(Reply::Done)
    }
    pub(super) async fn close_keyed(&self, identity: Identity) -> Result<Reply> {
        let scope = {
            let mut state = self.running()?;
            let scope = match state.creations.get_mut(&identity) {
                Some(Receipt::Retired { cleanup: None }) => return Ok(Reply::Done),
                Some(receipt) => {
                    receipt.retire();
                    self.scope_locked(&mut state, &identity.0, false)?
                }
                None => None,
            };
            let Some(scope) = scope else {
                state.insert_creation(identity, Receipt::Retired { cleanup: None })?;
                return Ok(Reply::Done);
            };
            scope
        };
        rsi_counters::observe!(Locking);
        let _mutation = scope.entry.mutation.lock().await;
        let terminal = {
            rsi_counters::observe!(Locking);
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match state.creations.get(&identity) {
                Some(Receipt::Retired { cleanup }) => cleanup.clone(),
                // An uncertain allocation never supplied a terminal ID.
                _ => return Err(PtyError::OutcomeUnknown.into()),
            }
        };
        if let Some(terminal) = terminal {
            scope
                .entry
                .scope
                .execute(Operation::Close { terminal })
                .await?;
            rsi_counters::observe!(Locking);
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .creations
                .insert(identity, Receipt::Retired { cleanup: None });
            self.changed.notify_waiters();
        }
        Ok(Reply::Done)
    }
}
