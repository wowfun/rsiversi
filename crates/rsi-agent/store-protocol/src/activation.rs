//! The single active slot of a Session, shared by append and replay.
use crate::{
    ActivationId, AgentControlRecord, Result, SessionHeader, SessionId,
    StoreActivationPhase as Phase, StoreActiveActivation as Active, StoreError,
};
use rsi_agent_session_protocol::{
    AgentControlRecordBody as Body, AgentPath, ExecutionOwner, ProgramRunId, TurnId,
};

fn matching<'a>(slot: &'a mut Option<Active>, id: &ActivationId) -> Result<&'a mut Active> {
    slot.as_mut()
        .filter(|active| &active.activation_id == id)
        .ok_or_else(|| StoreError::Corrupt("control does not match the active activation".into()))
}

impl Active {
    fn start(
        header: &SessionHeader,
        activation_id: &ActivationId,
        parent: Option<&SessionId>,
        root: &SessionId,
        path: &AgentPath,
    ) -> Result<Self> {
        let matches = match header.fork_origin() {
            Some(origin) => {
                root == &origin.root_session_id
                    && parent == Some(origin.parent.session_id())
                    && path == &origin.path
            }
            None => root == header.session_id() && parent.is_none() && path.depth() == 0,
        };
        if !matches {
            return Err(StoreError::Invalid(
                "activation lineage disagrees with immutable Header".into(),
            ));
        }
        Ok(Self {
            activation_id: activation_id.clone(),
            parent_session_id: parent.cloned(),
            turn_id: None,
            phase: Phase::Running,
            completion_reserved_bytes: None,
            completion_to_program: false,
        })
    }

    fn reserve_completion(&mut self, parent: &SessionId, maximum_bytes: u64) -> Result<()> {
        if self.parent_session_id.as_ref() != Some(parent) || self.reserved() {
            return Err(StoreError::Corrupt(
                "completion reservation disagrees with its active child".into(),
            ));
        }
        self.completion_reserved_bytes = Some(maximum_bytes);
        Ok(())
    }

    fn reserve_program(
        &mut self,
        header: &SessionHeader,
        run_id: &ProgramRunId,
        ordinal: u32,
    ) -> Result<()> {
        if !matches!(
            header.execution_owner(),
            Some(ExecutionOwner::ProgramRun {
                run_id: expected, ordinal: expected_ordinal, ..
            }) if expected == run_id && *expected_ordinal == ordinal
        ) {
            return Err(StoreError::Invalid(
                "program completion differs from Header ownership".into(),
            ));
        }
        if self.reserved() {
            return Err(StoreError::Corrupt(
                "program sink is already reserved".into(),
            ));
        }
        self.completion_to_program = true;
        Ok(())
    }

    fn bind_turn(&mut self, turn: &TurnId) -> Result<bool> {
        match &self.turn_id {
            Some(bound) if bound != turn => Err(StoreError::Corrupt(
                "claim disagrees with active activation Turn".into(),
            )),
            Some(_) => Ok(false),
            None => {
                self.turn_id = Some(turn.clone());
                Ok(true)
            }
        }
    }

    fn transition_wait(&mut self, turn: &TurnId, from: Phase, to: Phase) -> Result<()> {
        if self.turn_id.as_ref() != Some(turn) || self.phase != from {
            return Err(StoreError::Corrupt(
                "wait disagrees with the activation Turn or phase".into(),
            ));
        }
        self.phase = to;
        Ok(())
    }

    fn reserved(&self) -> bool {
        self.completion_reserved_bytes.is_some() || self.completion_to_program
    }
}

fn check_steering(slot: Option<&Active>, bound: &TurnId) -> Result<()> {
    if slot.is_some_and(|active| {
        active.turn_id.as_ref() == Some(bound)
            && matches!(active.phase, Phase::Running | Phase::Parked)
    }) {
        Ok(())
    } else {
        Err(StoreError::Invalid(
            "steering binding requires the current activation Turn".into(),
        ))
    }
}

/// Applies one admitted control in order. Returns whether the slot changed.
/// The caller supplies the immutable Header on demand and owns parent capacity
/// checks, durable conflict detection and rollback of a refused append.
pub fn apply_activation_control<'h>(
    slot: &mut Option<Active>,
    record: &AgentControlRecord,
    header: impl FnOnce() -> Result<&'h SessionHeader>,
) -> Result<bool> {
    match record.body() {
        Body::ActivationStarted {
            activation_id,
            parent_session_id,
            root_session_id,
            path,
        } => {
            if slot.is_some() {
                return Err(StoreError::Corrupt(
                    "activation start follows an unsettled activation".into(),
                ));
            }
            *slot = Some(Active::start(
                header()?,
                activation_id,
                parent_session_id.as_ref(),
                root_session_id,
                path,
            )?);
        }
        Body::MessageClaimed {
            activation_id,
            turn_id,
            ..
        } => {
            return matching(slot, activation_id)?.bind_turn(turn_id);
        }
        Body::ActivationWaitingForDescendants { activation_id } => {
            let active = matching(slot, activation_id)?;
            if active.phase != Phase::Running {
                return Err(StoreError::Corrupt(
                    "activation wait requires a running activation".into(),
                ));
            }
            active.phase = Phase::WaitingForDescendants;
        }
        Body::CompletionReserved {
            activation_id,
            parent_session_id,
            maximum_bytes,
        } => {
            matching(slot, activation_id)?.reserve_completion(parent_session_id, *maximum_bytes)?;
        }
        Body::ProgramCompletionReserved {
            activation_id,
            run_id,
            ordinal,
        } => {
            matching(slot, activation_id)?.reserve_program(header()?, run_id, *ordinal)?;
        }
        Body::ActivationSettled { activation_id, .. } => {
            let active = matching(slot, activation_id)?;
            if active.parent_session_id.is_some()
                && !active.reserved()
                && header()?.completion_parent().is_some()
            {
                return Err(StoreError::Corrupt(
                    "activation settlement requires a completion reservation".into(),
                ));
            }
            *slot = None;
        }
        Body::WaitParked {
            activation_id,
            turn_id,
            ..
        } => {
            matching(slot, activation_id)?.transition_wait(
                turn_id,
                Phase::Running,
                Phase::Parked,
            )?;
        }
        Body::WaitResumed {
            activation_id,
            turn_id,
            ..
        } => {
            matching(slot, activation_id)?.transition_wait(
                turn_id,
                Phase::Parked,
                Phase::Running,
            )?;
        }
        Body::MessageAccepted {
            bound_turn_id: Some(bound),
            ..
        } => {
            check_steering(slot.as_ref(), bound)?;
            return Ok(false);
        }
        _ => return Ok(false),
    }
    Ok(true)
}
