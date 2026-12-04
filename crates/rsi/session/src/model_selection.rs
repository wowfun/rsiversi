//! Finite selection reads; execution captures again at its Step boundary.
use super::{
    HandleState, LocalSessionHandle, Result, SessionError, SessionHeader, map_ai_error,
    map_store_error,
};
use rsi_agent_session_protocol::{CommandRevision, DomainSnapshot, ModelSelection};
use std::sync::Arc;

impl LocalSessionHandle {
    pub(super) async fn current_model_read(
        &self,
    ) -> Result<rsi_session_protocol::SessionModelView> {
        use rsi_session_protocol::{ModelAvailability, ModelSelectionRead, SessionModelView};
        let (selection, revision) = self.current_model_selection().await?;
        let availability = match self.language.describe(&selection.model) {
            Ok(description) => match description
                .profile()
                .reasoning_efforts()
                .resolve(selection.reasoning_effort.as_ref())
            {
                Ok(_) => ModelAvailability::Available { description },
                Err(error) => ModelAvailability::Unavailable {
                    reason: error.to_string().chars().take(512).collect(),
                },
            },
            Err(error) => ModelAvailability::Unavailable {
                reason: error.to_string().chars().take(512).collect(),
            },
        };
        Ok(SessionModelView {
            revision,
            current_model: ModelSelectionRead {
                selection,
                availability,
            },
        })
    }
    pub(super) async fn current_model_selection(
        &self,
    ) -> Result<(ModelSelection, CommandRevision)> {
        self.lifecycle.check()?;
        let resolve = |header: &SessionHeader, snapshot: Option<&DomainSnapshot>| {
            rsi_agent_model_selection::resolve_selection(header, snapshot, None)
                .map_err(|error| SessionError::Invalid(error.to_string()))
        };
        let header = {
            let state = self.state.lock().await;
            match &*state {
                HandleState::Fresh(draft) => {
                    let snapshot = draft
                        .baseline()
                        .initial_state(rsi_agent_model_selection::DOMAIN);
                    return Ok((resolve(draft.header(), snapshot)?, draft.revision()));
                }
                HandleState::Attached(header) => Arc::clone(header),
                HandleState::Expired => return Err(SessionError::NotFound("draft lease".into())),
            }
        };
        let page = self
            .store
            .read_domain_states(
                self.session_id(),
                None,
                Some(rsi_agent_model_selection::DOMAIN),
            )
            .await
            .map_err(map_store_error)?;
        let selection = resolve(&header, page.states.first().map(|state| &state.snapshot))?;
        Ok((
            selection,
            CommandRevision::Durable {
                control_seq: page.durable_control_seq,
            },
        ))
    }
    pub(super) fn validate_model_selection(&self, selection: &ModelSelection) -> Result<()> {
        selection
            .validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        self.language
            .describe(&selection.model)
            .map_err(|error| map_ai_error(&error))?
            .profile()
            .reasoning_efforts()
            .resolve(selection.reasoning_effort.as_ref())
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Ok(())
    }
}
