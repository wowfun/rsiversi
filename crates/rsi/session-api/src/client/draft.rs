use super::{BoundSession, Handle, Operation, SessionError, malformed};
use rsi_agent_session_protocol::CommandRevision;
use rsi_session_protocol::{Result, SelectDraftPreset, SessionDraftView};

impl Handle {
    pub(super) async fn checked_draft_snapshot(&self) -> Result<SessionDraftView> {
        let frozen = self.bound();
        let view: SessionDraftView = frozen.call(Operation::DraftSnapshot, &()).await?;
        self.adopt_draft_view(&frozen, view, Operation::DraftSnapshot)
    }

    pub(super) async fn discard_checked_inputs(
        &self,
        request: rsi_session_protocol::DiscardDraftInputs,
    ) -> Result<SessionDraftView> {
        request.validate()?;
        let frozen = self.bound();
        let view: SessionDraftView = frozen.call(Operation::DiscardDraftInputs, &request).await?;
        if view
            .command_inputs
            .iter()
            .any(|input| request.message_ids.contains(&input.message.message_id))
        {
            return Err(malformed(Operation::DiscardDraftInputs));
        }
        self.adopt_draft_view(&frozen, view, Operation::DiscardDraftInputs)
    }

    fn adopt_draft_view(
        &self,
        frozen: &BoundSession,
        mut view: SessionDraftView,
        operation: Operation,
    ) -> Result<SessionDraftView> {
        if view.validate().is_err() || view.header != frozen.header {
            return Err(malformed(operation));
        }
        view.header = frozen.header.clone();
        let mut binding = self.binding.write().expect("Session binding poisoned");
        if binding.session.target == frozen.target {
            binding.draft_revision = Some(binding.draft_revision.unwrap_or(0).max(view.revision));
        }
        Ok(view)
    }

    pub(super) async fn select_checked_preset(
        &self,
        request: SelectDraftPreset,
    ) -> Result<SessionDraftView> {
        let revision = request
            .expected_revision
            .checked_add(1)
            .ok_or_else(|| SessionError::Invalid("draft revision cannot advance".into()))?;
        let frozen = self.bound();
        let expected_header = frozen
            .header
            .for_preset(&request.preset_id)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let result: Result<SessionDraftView> = frozen.call(Operation::SelectPreset, &request).await;
        if matches!(&result, Err(SessionError::CommandRevisionConflict { expected, .. }) if *expected != (CommandRevision::Draft { revision: request.expected_revision }))
        {
            return Err(malformed(Operation::SelectPreset));
        }
        let mut view = result?;
        if view.validate().is_err()
            || !view.command_inputs.is_empty()
            || *view.header != *expected_header
            || view.revision != revision
        {
            return Err(malformed(Operation::SelectPreset));
        }
        let next = match expected_header {
            std::borrow::Cow::Borrowed(_) => frozen.clone(),
            std::borrow::Cow::Owned(_) => {
                BoundSession::new(&frozen.state, view.header.clone(), Operation::SelectPreset)?
            }
        };
        let mut binding = self.binding.write().expect("Session binding poisoned");
        if binding.session.target != frozen.target
            || binding
                .draft_revision
                .is_some_and(|current| current > revision)
        {
            return Err(malformed(Operation::SelectPreset));
        }
        view.header = next.header.clone();
        binding.session = next;
        binding.draft_revision = Some(revision);
        Ok(view)
    }
}
