use super::{
    AgentPresetId, Arc, DraftClaim, LocalSessionService, Result, SessionError, SessionHandle,
    drafts, map_store_error, map_workspace_error,
};
use rsi_session_protocol::{BlankSession, OpenWorkspaceConversation};

impl LocalSessionService {
    pub(super) async fn workspace_preset(
        &self,
        requested: Option<AgentPresetId>,
    ) -> Result<AgentPresetId> {
        let id = match requested {
            Some(id) => id,
            None => self
                .composition
                .default_preset_id()
                .await
                .map_err(|e| SessionError::Backend(e.to_string()))?,
        };
        Ok(id)
    }

    pub(super) async fn import_conversation(
        &self,
        mut chat: rsi_session_protocol::ChatImport,
    ) -> Result<rsi_session_protocol::ChatImported> {
        use rsi_agent_session_protocol::{
            AgentControlRecord, AgentControlRecordBody, SessionFact, SessionFactBody,
            SessionHeader, SessionId,
        };
        use rsi_agent_store_protocol::{AtomicAgentCommit, AtomicSessionAppend};
        use rsi_session_protocol::SessionService as _;
        let limits = self
            .chat_import_limits()
            .await?
            .ok_or(SessionError::Api(rsi_api_protocol::ApiError::Unauthorized))?;
        if chat.exchanges.is_empty() || chat.exchanges.len() > limits.max_exchanges {
            return Err(SessionError::Invalid(
                "invalid imported conversation length".into(),
            ));
        }
        let workspace = self
            .services
            .workspace
            .get(&chat.workspace_id)
            .await
            .map_err(|e| map_workspace_error(&e))?;
        let _admission = self.admit(workspace.coordinates.location())?;
        let navigation = self
            .navigation()
            .ok_or(SessionError::Api(rsi_api_protocol::ApiError::Unavailable))?;
        let mut facts = Vec::with_capacity(chat.exchanges.len());
        for exchange in chat.exchanges {
            let body = SessionFactBody::ImportedExchange {
                title: chat.title.take(),
                asked_at_ms: exchange.asked_at_ms,
                question: exchange.question,
                reply: exchange.reply,
            };
            let fact = SessionFact::new(facts.len() as u64 + 1, exchange.ended_at_ms, body)
                .map_err(|e| SessionError::Invalid(e.to_string()))?;
            facts.push(Arc::new(fact));
        }
        let mut id = [0; 16];
        getrandom::fill(&mut id)
            .map_err(|_| SessionError::Backend("Session entropy unavailable".into()))?;
        let session_id =
            SessionId::new(format!("sess_{}", hex::encode(id))).expect("hexadecimal Session ID");
        let header = SessionHeader::new(
            session_id.clone(),
            chat.created_at_ms,
            workspace.coordinates,
            self.workspace_preset(None).await?,
            self.settings.current()?,
        )
        .map_err(|e| SessionError::Invalid(e.to_string()))?;
        let mut draft = super::AgentSessionDraft::new(header.clone(), self.composition.clone())
            .await
            .map_err(|e| SessionError::Backend(e.to_string()))?
            .with_workspace_environment(Some(workspace.id.clone()));
        self.initialize_team(&mut draft)?;
        let commit = draft
            .freeze()
            .initial_commit()
            .map_err(|e| SessionError::Backend(e.to_string()))?;
        let selection = AgentControlRecord::new(
            1,
            header.created_at_ms(),
            AgentControlRecordBody::DomainStateCommitted { commit },
        )
        .map_err(|e| SessionError::Backend(e.to_string()))?;
        self.check_origin()?;
        self.services
            .store
            .commit_agent(AtomicAgentCommit {
                sessions: vec![AtomicSessionAppend {
                    session_id: session_id.clone(),
                    header: Some(header),
                    expected_fact_seq: 0,
                    expected_control_seq: 0,
                    facts,
                    controls: vec![selection],
                }],
                required_active_activations: vec![],
                quiescent_descendants_of: None,
            })
            .await
            .map_err(map_store_error)?;
        let enrolled = match navigation.attach_workspace_session(
            self.origin.clone(),
            workspace.id,
            session_id.clone(),
        ) {
            Ok(enroll) => enroll.await.is_ok(),
            Err(_) => false,
        };
        Ok(rsi_session_protocol::ChatImported {
            session_id,
            enrolled,
        })
    }

    pub(super) async fn open_workspace_conversation(
        &self,
        request: OpenWorkspaceConversation,
    ) -> Result<Arc<dyn SessionHandle>> {
        let workspace = self
            .services
            .workspace
            .get(&request.workspace_id)
            .await
            .map_err(|e| map_workspace_error(&e))?;
        let _admission = self.admit(workspace.coordinates.location())?;
        let explicit = request.agent_preset_id.is_some();
        let preset = self.workspace_preset(request.agent_preset_id).await?;
        if let Some(navigation) = self.navigation() {
            let archived = navigation.archived_sessions();
            let mut after = None;
            loop {
                let page = self
                    .services
                    .store
                    .list_session_activity(
                        &rsi_execution::ExecutionLocations::all(),
                        rsi_agent_store_protocol::ActivityScope::WorkspaceWithoutFacts(
                            &workspace.coordinates,
                        ),
                        after.as_ref(),
                        64,
                    )
                    .await
                    .map_err(map_store_error)?;
                after = page
                    .sessions
                    .last()
                    .map(rsi_agent_store_protocol::StoreActivityRow::cursor);
                for row in page.sessions {
                    if !archived.contains(&row.session_id)
                        && navigation.workspace_contains(&workspace.id, &row.session_id)
                        && let Some(handle) = self
                            .workspace_candidate(&row.session_id, &preset, explicit)
                            .await?
                    {
                        return Ok(handle);
                    }
                }
                if !page.has_more {
                    break;
                }
            }
        }
        Ok(self
            .open_draft(
                drafts::DraftRequest::Shared(BlankSession {
                    workspace: Some(workspace.id),
                    coordinates: workspace.coordinates,
                    session_id: request.fresh,
                    agent_preset_id: Some(preset),
                }),
                DraftClaim::Exclusive,
            )
            .await?)
    }

    async fn workspace_candidate(
        &self,
        id: &super::SessionId,
        preset: &AgentPresetId,
        explicit: bool,
    ) -> Result<Option<Arc<dyn SessionHandle>>> {
        let handle = match self.attach_local(id).await {
            Ok(handle) => handle,
            Err(
                SessionError::NotFound(_)
                | SessionError::Api(rsi_api_protocol::ApiError::Unauthorized),
            ) => return Ok(None),
            Err(error) => return Err(error),
        };
        {
            let state = rsi_counters::observe!(Locking, handle.state.lock().await);
            let header = state.header()?;
            if header.history_origin().is_some()
                || header.execution_owner().is_some()
                || header.protection().is_some()
            {
                return Ok(None);
            }
        }
        if !explicit && handle.credential_is_host_owner()? {
            match handle.select_agent_preset(preset.clone()).await {
                Ok(_) => {}
                Err(SessionError::NotFound(_) | SessionError::CommandRevisionConflict { .. }) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        } else {
            let view = handle.preset_view().await?;
            if view.revision.is_none() || view.preset_id != *preset {
                return Ok(None);
            }
        }
        Ok(Some(handle))
    }
}
