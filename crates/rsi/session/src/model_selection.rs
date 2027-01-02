//! Finite selection reads; execution captures again at its Step boundary.
use super::{
    HandleState, LocalSessionHandle, Result, SessionError, SessionHeader, map_ai_error,
    map_store_error,
};
use rsi_agent_session_protocol::{CommandRevision, DomainSnapshot, ModelSelection};
use std::sync::Arc;

pub(super) struct SelectedModel {
    pub(super) header: Arc<SessionHeader>,
    pub(super) selection: ModelSelection,
    revision: CommandRevision,
    durable_through: Option<u64>,
}

impl LocalSessionHandle {
    pub(super) async fn selected_model(&self) -> Result<SelectedModel> {
        self.model_at(self.reconciled_state().await?).await
    }

    pub(super) async fn current_model_read(
        &self,
    ) -> Result<(
        rsi_session_protocol::SessionModelView,
        Option<(Arc<SessionHeader>, u64)>,
    )> {
        use rsi_session_protocol::{ModelAvailability, ModelSelectionRead, SessionModelView};
        let SelectedModel {
            header,
            selection,
            revision,
            durable_through,
        } = self.selected_model().await?;
        let availability = match self.services.language.describe(&selection.model) {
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
        Ok((
            SessionModelView {
                revision,
                current_model: ModelSelectionRead {
                    selection,
                    availability,
                },
            },
            durable_through.map(|through| (header, through)),
        ))
    }
    pub(super) async fn current_model_selection(&self) -> Result<ModelSelection> {
        Ok(self
            .model_at(rsi_counters::observe!(Locking, self.state.lock().await))
            .await?
            .selection)
    }
    async fn model_at(
        &self,
        state: tokio::sync::MutexGuard<'_, HandleState>,
    ) -> Result<SelectedModel> {
        self.lifecycle.check()?;
        let resolve = |header: &SessionHeader, snapshot: Option<&DomainSnapshot>| {
            rsi_agent_model_selection::resolve_selection(header, snapshot, None)
                .map_err(|error| SessionError::Invalid(error.to_string()))
        };
        let header = match &*state {
            HandleState::Fresh(draft) => {
                let snapshot = draft
                    .baseline()
                    .initial_state(rsi_agent_model_selection::DOMAIN);
                return Ok(SelectedModel {
                    header: Arc::clone(draft.header()),
                    selection: resolve(draft.header(), snapshot)?,
                    revision: draft.revision(),
                    durable_through: None,
                });
            }
            HandleState::Attached(header) => Arc::clone(header),
            HandleState::Expired => return Err(SessionError::NotFound("draft lease".into())),
        };
        drop(state);
        let page = self
            .services
            .store
            .read_domain_states(
                self.session_id(),
                None,
                Some(rsi_agent_model_selection::DOMAIN),
            )
            .await
            .map_err(map_store_error)?;
        let selection = resolve(&header, page.states.first().map(|state| &state.snapshot))?;
        Ok(SelectedModel {
            header,
            selection,
            revision: CommandRevision::Durable {
                control_seq: page.durable_control_seq,
            },
            durable_through: Some(page.durable_fact_seq),
        })
    }
    pub(super) fn validate_model_selection(&self, selection: &ModelSelection) -> Result<()> {
        self.services
            .language
            .describe(&selection.model)
            .map_err(|error| map_ai_error(&error))?
            .profile()
            .reasoning_efforts()
            .resolve(selection.reasoning_effort.as_ref())
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Ok(())
    }
}
