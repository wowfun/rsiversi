//! Controller epochs and input receipts remain authoritative in Rust.
use super::{
    AGENT_ATTACHMENT, Arc, Digest, InputReceipt, InputState, Operation, Phase, PtyError, RECEIPTS,
    Record, Reply, Result, Scope, Sha256, Term, TermState, Terminal, lock, unavailable,
};
impl Scope {
    pub(super) async fn dispatch(
        &self,
        operation: Operation,
        lease: Option<rsi_execution::ExecutionLease>,
    ) -> Result<Reply> {
        rsi_counters::observe!(Verification);
        operation.validate()?;
        match operation {
            Operation::List => Ok(Reply::List(
                self.active()?
                    .terminals
                    .values()
                    .map(|term| lock(&term.inner).status.clone())
                    .collect(),
            )),
            Operation::Attach { terminal } => Ok(Reply::Attached(self.term(&terminal)?.attach()?)),
            Operation::Read {
                terminal,
                attachment,
                stream_epoch,
                cursor,
                wait_for_output,
            } => Ok(Reply::Output(
                self.term(&terminal)?
                    .read(&attachment, stream_epoch, cursor, wait_for_output)
                    .await?,
            )),
            Operation::Input {
                terminal,
                attachment,
                epoch,
                sequence,
                bytes,
            } => Ok(Reply::Input(
                self.term(&terminal)?
                    .input(&attachment, epoch, sequence, bytes, lease.as_ref())
                    .await?,
            )),
            Operation::Receipt {
                terminal,
                epoch,
                sequence,
            } => Ok(Reply::Input(self.term(&terminal)?.receipt(epoch, sequence))),
            Operation::Takeover {
                terminal,
                attachment,
            } => Ok(Reply::Terminal(
                self.term(&terminal)?.transfer(&attachment, None)?,
            )),
            Operation::HandBack {
                terminal,
                attachment,
                epoch,
            } => {
                let term = self.term(&terminal)?;
                let _view = term.process.view(lease.as_ref()).map_err(super::native)?;
                Ok(Reply::Terminal(term.transfer(&attachment, Some(epoch))?))
            }
            Operation::Resize {
                terminal,
                attachment,
                epoch,
                size,
            } => Ok(Reply::Terminal(
                self.term(&terminal)?
                    .resize(&attachment, epoch, size, lease.as_ref())
                    .await?,
            )),
            Operation::Detach {
                terminal,
                attachment,
                epoch,
            } => {
                self.term(&terminal)?.detach(&attachment, Some(epoch))?;
                Ok(Reply::Done)
            }
            Operation::Close { terminal } => {
                let _closing = self.closing.lock().await;
                let term = self.active()?.terminals.get(&terminal).cloned();
                if let Some(term) = term {
                    term.process.terminate();
                    term.closed().await?;
                    lock(&self.inner).terminals.remove(&terminal);
                }
                Ok(Reply::Done)
            }
            Operation::CloseAll => {
                self.close_all(false).await?;
                Ok(Reply::Done)
            }
        }
    }
}
impl Term {
    pub(super) fn controller(state: &TermState, attachment: &str, epoch: u64) -> Result<()> {
        if state.status.controller.as_deref() != Some(attachment)
            || state.status.controller_epoch != epoch
            || !state.followers.contains_key(attachment)
        {
            return Err(PtyError::StaleController);
        }
        if !matches!(state.status.phase, Phase::Running) {
            return Err(unavailable());
        }
        Ok(())
    }
    fn transfer(&self, attachment: &str, return_epoch: Option<u64>) -> Result<Terminal> {
        if attachment == AGENT_ATTACHMENT {
            return Err(PtyError::StaleController);
        }
        let mut state = lock(&self.inner);
        let destination = if let Some(epoch) = return_epoch {
            Self::controller(&state, attachment, epoch)?;
            AGENT_ATTACHMENT
        } else {
            attachment
        };
        if !state.followers.contains_key(destination)
            || !matches!(state.status.phase, Phase::Running)
        {
            return Err(unavailable());
        }
        if state.input_pending() || state.resizing {
            return Err(PtyError::Capacity);
        }
        state.status.controller_epoch = state
            .status
            .controller_epoch
            .checked_add(1)
            .ok_or(PtyError::Capacity)?;
        state.status.controller = Some(destination.into());
        state.next_input = 1;
        let mut status = state.status.clone();
        status.can_hand_back =
            return_epoch.is_none() && state.followers.contains_key(AGENT_ATTACHMENT);
        drop(state);
        self.changed.notify_waiters();
        Ok(status)
    }
    pub(super) fn detach(&self, attachment: &str, epoch: Option<u64>) -> Result<()> {
        let mut state = lock(&self.inner);
        // A delayed detach from an older controller epoch must not remove a newer owner.
        if state.status.controller.as_deref() == Some(attachment) {
            if epoch.is_some_and(|epoch| state.status.controller_epoch != epoch) {
                return Err(PtyError::StaleController);
            }
            state.status.controller_epoch = if epoch.is_some() {
                state
                    .status
                    .controller_epoch
                    .checked_add(1)
                    .ok_or(PtyError::Capacity)?
            } else {
                state.status.controller_epoch.saturating_add(1)
            };
            state.status.controller = None;
            state.next_input = 1;
        }
        state.followers.remove(attachment);
        drop(state);
        self.changed.notify_waiters();
        Ok(())
    }
    fn receipt(&self, epoch: u64, sequence: u64) -> InputReceipt {
        let state = lock(&self.inner);
        InputReceipt {
            epoch,
            sequence,
            result: state
                .input_record(epoch, sequence)
                .map_or(InputState::Unknown, |record| record.receipt.clone()),
        }
    }
    async fn input(
        self: Arc<Self>,
        attachment: &str,
        epoch: u64,
        sequence: u64,
        bytes: Vec<u8>,
        lease: Option<&rsi_execution::ExecutionLease>,
    ) -> Result<InputReceipt> {
        let process = self.process.view(lease).map_err(super::native)?;
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| PtyError::Unavailable("Tokio runtime is unavailable".into()))?;
        rsi_counters::observe!(Hashing);
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        {
            let mut state = lock(&self.inner);
            Self::controller(&state, attachment, epoch)?;
            if sequence != state.next_input
                && let Some(record) = state.input_record(epoch, sequence)
            {
                if record.digest != digest {
                    return Err(PtyError::InputConflict);
                }
                return Ok(InputReceipt {
                    epoch,
                    sequence,
                    result: record.receipt.clone(),
                });
            }
            if state.input_pending() || state.resizing {
                return Err(PtyError::Capacity);
            }
            if sequence != state.next_input {
                return Err(PtyError::InputConflict);
            }
            state.next_input = state.next_input.checked_add(1).ok_or(PtyError::Capacity)?;
            if state.receipts.len() == RECEIPTS {
                state.receipts.pop_front();
            }
            state.receipts.push_back(Record {
                epoch,
                sequence,
                digest,
                receipt: InputState::Pending,
            });
        }
        let mut guard = InputGuard {
            term: self,
            result: InputState::Unknown,
        };
        runtime
            .spawn(async move {
                guard.result = match process.write(&bytes).await {
                    Ok(bytes) => InputState::Accepted { bytes },
                    Err(_) => InputState::Unknown,
                };
                InputReceipt {
                    epoch,
                    sequence,
                    result: guard.result.clone(),
                }
            })
            .await
            .map_err(|_| PtyError::OutcomeUnknown)
    }
}
struct InputGuard {
    term: Arc<Term>,
    result: InputState,
}
impl Drop for InputGuard {
    fn drop(&mut self) {
        let mut state = lock(&self.term.inner);
        // No write can follow this one until the pending receipt settles.
        let record = state
            .receipts
            .back_mut()
            .expect("admitted write has a receipt");
        std::mem::swap(&mut record.receipt, &mut self.result);
        if state.reader_done {
            drop(state);
            self.term.changed.notify_waiters();
        }
    }
}
