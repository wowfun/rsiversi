//! Captured fork preparation; the source and child remain unpublished by callbacks.
use super::*;
use rsi_agent_composition_protocol::{ContributionKind, DomainBaseline, ForkTransformContext};
use rsi_agent_store_protocol::StoreForkBoundary;

impl AgentKernel {
    pub(super) async fn prepare_independent_fork(
        &self,
        request: rsi_agent_turn_protocol::PrepareFork,
    ) -> TurnResult<PreparedFreshSession> {
        let id = request.source.session_id();
        let lease = self
            .inner
            .store
            .prepare_session(id)
            .await
            .map_err(turn_store_error)?;
        let (source, _, _) = store_reads::read_prepared(
            &self.inner,
            id,
            MAXIMUM_SESSION_HEADER_BYTES,
            Some(lease.clone()),
            |store, id| async move { store.header(&id).await },
        )
        .await
        .map_err(turn_store_error)?;
        if source != request.source {
            return Err(TurnError::Invalid("fork source Header changed".into()));
        }
        let point = request.point;
        if matches!(
            point,
            rsi_agent_session_protocol::ForkPoint::BeforeStep { .. }
        ) {
            return Err(TurnError::Invalid(
                "a pre-Step fork requires its invoking Tool".into(),
            ));
        }
        let boundary = self
            .inner
            .store
            .resolve_fork_boundary(source.session_id(), &point, request.turns)
            .await
            .map_err(turn_store_error)?;
        let history = rsi_agent_session_protocol::HistoryOrigin {
            parent_session_id: source.session_id().clone(),
            parent_header_fingerprint: source.fingerprint().to_owned(),
            point,
            resolved_after_seq: boundary.resolved_after_seq,
            resolved_fact_seq: boundary.resolved_fact_seq,
            resolved_control_seq: boundary.resolved_control_seq,
            requested_turns: request.turns,
            effective_turns: boundary.effective_turns,
        };
        let header = source
            .forked_independent(request.session_id, request.created_at_ms, history)
            .and_then(|header| header.with_agent_preset_id(request.agent_preset_id))
            .map_err(|error| TurnError::Invalid(error.to_string()))?;
        let composition = self
            .inner
            .composition
            .pin_session(&header, None)
            .await
            .map_err(turn_composition_error)?;
        let mut baseline = self
            .fork_baseline(
                &source,
                &composition,
                &request.turns,
                &boundary,
                request.cancellation.clone(),
            )
            .await?;
        if request.cancellation.is_cancelled() || self.inner.stop_worker.is_cancelled() {
            return Err(TurnError::ExecutionUnavailable);
        }
        let workspace = self.workspace_environment(id, Some(lease.clone())).await?;
        baseline.retain(Arc::new(lease));
        PreparedFreshSession::from_baseline(header, composition, baseline)
            .map(|fresh| fresh.with_workspace_environment(workspace))
            .map_err(turn_composition_error)
    }
    pub(super) async fn fresh_fork_baseline(
        &self,
        source: &SessionHeader,
        composition: &AgentCompositionPin,
        selection: &rsi_agent_session_protocol::ForkTurnSelection,
    ) -> TurnResult<DomainBaseline> {
        if matches!(
            selection,
            rsi_agent_session_protocol::ForkTurnSelection::All
        ) && fork_history::capture(&self.inner, source).await?.len()
            >= rsi_agent_session_protocol::MAXIMUM_FORK_HISTORY_DEPTH
        {
            return Err(TurnError::Capacity);
        }
        DomainBaseline::new(composition.domains().clone())
            .map_err(|error| turn_composition_error(error.into()))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) async fn fork_baseline(
        &self,
        source: &SessionHeader,
        composition: &AgentCompositionPin,
        selection: &rsi_agent_session_protocol::ForkTurnSelection,
        boundary: &StoreForkBoundary,
        requested: CancellationToken,
    ) -> TurnResult<DomainBaseline> {
        let mut baseline = self
            .fresh_fork_baseline(source, composition, selection)
            .await?;
        let latest_plugin_records = if matches!(
            selection,
            rsi_agent_session_protocol::ForkTurnSelection::None
        ) {
            None
        } else {
            observation::read_domain_state_page_bounded(
                &self.inner,
                source.session_id(),
                None,
                Some(rsi_agent_session_protocol::PLUGIN_RECORDS_DOMAIN),
            )
            .await
            .map_err(turn_store_error)?
            .states
            .into_iter()
            .next()
            .map(|state| state.snapshot)
        };
        if boundary.resolved_control_seq == 0
            && (matches!(
                selection,
                rsi_agent_session_protocol::ForkTurnSelection::None
            ) || source.history_origin().is_none())
            && latest_plugin_records.is_none()
        {
            return Ok(baseline);
        }
        // A child starts with its captured domain baseline at control 1. A
        // further fork before its first completed Turn must transform that
        // baseline, never the live state of the currently invoking Turn.
        let control_seq = boundary.resolved_control_seq.max(1);
        let mut domains_vec: Vec<rsi_agent_session_protocol::DomainSnapshot> =
            if boundary.resolved_control_seq == 0 && source.history_origin().is_none() {
                Vec::new()
            } else {
                observation::read_domain_states_bounded(
                    &self.inner,
                    source.session_id(),
                    Some(control_seq),
                )
                .await
                .map_err(turn_store_error)?
                .states
                .into_iter()
                .map(|state| state.snapshot)
                .collect()
            };
        if let Some(plugin_snap) = latest_plugin_records {
            match domains_vec.binary_search_by(|s| {
                s.identity()
                    .id()
                    .cmp(rsi_agent_session_protocol::PLUGIN_RECORDS_DOMAIN)
            }) {
                Ok(idx) => domains_vec[idx] = plugin_snap,
                Err(idx) => domains_vec.insert(idx, plugin_snap),
            }
        }
        let cancellation = self.inner.stop_worker.child_token();
        let _close = cancellation.clone().drop_guard();
        let context = ForkTransformContext {
            source: Arc::new(source.clone()),
            selection: *selection,
            after_seq: boundary.resolved_after_seq,
            through_seq: boundary.resolved_fact_seq,
            through_control_seq: control_seq,
            domains: domains_vec.into(),
            facts: captured_history::capture(
                self,
                source.session_id(),
                boundary.resolved_fact_seq,
                cancellation.clone(),
            ),
        };
        let transform = async {
            let mut proposals = Vec::new();
            for entry in composition.contributions().entries() {
                let ContributionKind::ForkTransform(callback) = entry.kind() else {
                    continue;
                };
                let result = callback
                    .transform(&context, cancellation.clone())
                    .await
                    .map_err(|error| TurnError::Invalid(error.to_string()))?;
                if result.len()
                    > rsi_agent_session_protocol::MAXIMUM_SESSION_DOMAINS
                        .saturating_sub(proposals.len())
                {
                    return Err(TurnError::Capacity);
                }
                proposals.extend(result);
            }
            let mut inherited_domains = context.domains;
            let mut retained_fork_cas = Vec::new();
            if !proposals.iter().any(|proposal| {
                proposal.snapshot().identity().id()
                    == rsi_agent_session_protocol::PLUGIN_RECORDS_DOMAIN
            }) && let Ok(index) = inherited_domains.binary_search_by(|snapshot| {
                snapshot
                    .identity()
                    .id()
                    .cmp(rsi_agent_session_protocol::PLUGIN_RECORDS_DOMAIN)
            }) {
                let (filtered_snapshot, cas_leases) = self
                    .filter_plugin_records_for_fork(
                        source.session_id(),
                        &inherited_domains[index],
                        boundary.resolved_fact_seq,
                    )
                    .await?;
                if let Some(filtered) = filtered_snapshot {
                    Arc::make_mut(&mut inherited_domains)[index] = filtered;
                }
                retained_fork_cas = cas_leases;
            }
            baseline
                .inherit_transformed(&inherited_domains, &proposals)
                .map_err(|error| turn_composition_error(error.into()))?;
            if !retained_fork_cas.is_empty() {
                baseline.retain(Arc::new(retained_fork_cas));
            }
            Ok(baseline)
        };
        tokio::select! {
            () = cancellation.cancelled() => Err(TurnError::ExecutionUnavailable),
            () = requested.cancelled() => Err(TurnError::ExecutionUnavailable),
            result = tokio::time::timeout(Duration::from_secs(30), transform) => {
                result.map_err(|_| TurnError::Invalid("fork domain transformation deadline elapsed".into()))?
            }
        }
    }
}
