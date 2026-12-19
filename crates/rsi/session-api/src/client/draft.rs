use super::{Handle, Operation, SessionError, malformed};
use rsi_agent_session_protocol::CommandRevision;
use rsi_session_protocol::{Result, SelectDraftPreset, SessionDraftView};

impl Handle {
    pub(super) async fn checked_draft_snapshot(&self) -> Result<SessionDraftView> {
        let view: SessionDraftView = self.call(Operation::DraftSnapshot, &()).await?;
        self.adopt_draft_view(view, Operation::DraftSnapshot)
    }

    pub(super) async fn discard_checked_inputs(
        &self,
        request: rsi_session_protocol::DiscardDraftInputs,
    ) -> Result<SessionDraftView> {
        request.validate()?;
        let view: SessionDraftView = self.call(Operation::DiscardDraftInputs, &request).await?;
        if view
            .command_inputs
            .iter()
            .any(|input| request.message_ids.contains(&input.message.message_id))
        {
            return Err(malformed(Operation::DiscardDraftInputs));
        }
        self.adopt_draft_view(view, Operation::DiscardDraftInputs)
    }

    fn adopt_draft_view(
        &self,
        mut view: SessionDraftView,
        operation: Operation,
    ) -> Result<SessionDraftView> {
        if view.validate().is_err() {
            return Err(malformed(operation));
        }
        rsi_counters::observe!(Locking);
        let mut binding = self.binding.write().expect("Session binding poisoned");
        let expected = binding
            .header
            .for_preset(view.header.agent_preset_id())
            .map_err(|_| malformed(operation))?;
        if *expected != *view.header {
            return Err(malformed(operation));
        }
        if binding
            .draft_revision
            .is_none_or(|current| current <= view.revision)
        {
            if matches!(expected, std::borrow::Cow::Borrowed(_)) {
                view.header = binding.header.clone();
            } else {
                binding.header = view.header.clone();
            }
            binding.draft_revision = Some(view.revision);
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
        let frozen = self.cached_header();
        let expected_header = frozen
            .for_preset(&request.preset_id)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let result: Result<SessionDraftView> = self.call(Operation::SelectPreset, &request).await;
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
        rsi_counters::observe!(Locking);
        let mut binding = self.binding.write().expect("Session binding poisoned");
        if binding
            .draft_revision
            .is_some_and(|current| current > revision)
        {
            return Err(malformed(Operation::SelectPreset));
        }
        if let std::borrow::Cow::Borrowed(_) = expected_header {
            view.header = frozen;
        }
        binding.header = view.header.clone();
        binding.draft_revision = Some(revision);
        Ok(view)
    }
}
