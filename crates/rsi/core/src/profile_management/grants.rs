use super::{ApiError, Arc, Failure, Gate, GrantDocument, Manager, Principal, Reply, wire};
use rsi_api_protocol::CallOrigin;

impl Manager {
    #[cfg(all(target_os = "linux", feature = "full"))]
    pub(crate) fn visibility_changes(
        &self,
    ) -> tokio::sync::broadcast::Receiver<Option<rsi_api_protocol::DeviceId>> {
        self.visibility.subscribe()
    }
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn admit_ssh_stdio(
        &self,
        origin: &CallOrigin,
        target: &rsi_execution::ExecutionTargetId,
        server: &str,
        references: &std::collections::BTreeSet<rsi_credentials_protocol::CredentialRef>,
    ) -> rsi_api_protocol::Result<tokio_util::task::task_tracker::TaskTrackerToken> {
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        let state = self.state.lock().expect("MCP stdio grants");
        if state.closed {
            return Err(ApiError::ShuttingDown);
        }
        let device = match origin {
            CallOrigin::Local => return Ok(self.tasks.token()),
            CallOrigin::Ingress(_) => return Err(ApiError::Unauthorized),
            CallOrigin::Device(device) => device,
        };
        if device.revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        let principal = Principal::Device(device.credential_id().clone());
        state
            .gates
            .iter()
            .find_map(|(grant, gate)| {
                if grant.principal != principal || !gate.open {
                    return None;
                }
                let wire::GrantScope::SshStdio {
                    target: allowed,
                    server: name,
                    credentials,
                } = &grant.scope
                else {
                    return None;
                };
                (allowed == target
                    && name == server
                    && references
                        .iter()
                        .all(|reference| credentials.binary_search(reference).is_ok()))
                .then(|| gate.tasks.token())
            })
            .ok_or(ApiError::Unauthorized)
    }
    #[cfg(all(target_os = "linux", feature = "full"))]
    pub(crate) fn execution_visibility(
        &self,
        origin: &CallOrigin,
        scopes: (
            tokio::sync::OwnedSemaphorePermit,
            tokio::sync::OwnedSemaphorePermit,
        ),
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        use rsi_execution::{
            ExecutionLocation, ExecutionLocations, ExecutionOperation, ExecutionVisibility,
        };
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        let state = self.state.lock().expect("execution visibility grants");
        if state.closed {
            return Err(ApiError::ShuttingDown);
        }
        let device = match origin {
            CallOrigin::Local => {
                return Ok(ExecutionVisibility::new(
                    ExecutionLocations::all(),
                    ExecutionOperation::new((scopes, self.tasks.token())),
                ));
            }
            CallOrigin::Ingress(ingress) => {
                if ingress.revoked.is_cancelled() {
                    return Err(ApiError::Unauthorized);
                }
                return Ok(ExecutionVisibility::new(
                    ExecutionLocations::only(std::collections::BTreeSet::from([
                        ExecutionLocation::Local,
                    ]))
                    .map_err(|_| ApiError::Capacity)?,
                    ExecutionOperation::new((scopes, self.tasks.token())),
                ));
            }
            CallOrigin::Device(device) => device,
        };
        if device.revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        let principal = Principal::Device(device.credential_id().clone());
        let mut locations = std::collections::BTreeSet::from([ExecutionLocation::Local]);
        let mut permits = Vec::new();
        for (grant, gate) in &state.gates {
            if grant.principal == principal
                && gate.open
                && let wire::GrantScope::SshUse { target } = &grant.scope
            {
                locations.insert(ExecutionLocation::Ssh {
                    target: target.clone(),
                });
                permits.push(gate.tasks.token());
            }
        }
        Ok(ExecutionVisibility::new(
            ExecutionLocations::only(locations).map_err(|_| ApiError::Capacity)?,
            ExecutionOperation::new((scopes, permits)),
        ))
    }
    pub(super) fn grants(&self) -> Reply<Arc<GrantDocument>> {
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        Ok(Ok(self
            .state
            .lock()
            .expect("Profile grants")
            .document
            .clone()))
    }
    pub(super) async fn set_grant(&self, change: wire::SetGrant) -> Reply<Arc<GrantDocument>> {
        self.domain
            .ensure_available()
            .map_err(rsi_storage_domain::storage_error)?;
        let expected = change.validate()?;
        let writer = self
            .writer
            .acquire()
            .await
            .map_err(|_| ApiError::ShuttingDown)?;
        let current = self.state.lock().expect("Profile grants").document.clone();
        if current.0.revision != change.expected {
            return Ok(Err(Failure::Conflict));
        }
        if change.granted
            && let Principal::Device(device) = &change.scope.principal
            && !self.administration.contains(device)?
        {
            return Err(ApiError::Invalid(
                "Profile grants require a registered device".into(),
            ));
        }
        let revision = expected.checked_add(1).ok_or(ApiError::Capacity)?;
        let scopes = &current.0.scopes;
        let (before, after) = match scopes.binary_search(&change.scope) {
            Ok(index) => (&scopes[..index], &scopes[index + 1..]),
            Err(_) if change.granted && scopes.len() == wire::Grants::MAXIMUM_SCOPES => {
                return Ok(Err(Failure::Busy));
            }
            Err(index) => scopes.split_at(index),
        };
        let document = wire::Grants {
            revision: revision.to_string(),
            scopes: before
                .iter()
                .chain(change.granted.then_some(&change.scope))
                .chain(after)
                .cloned()
                .collect(),
        };
        let invalidate = || {
            if let (Principal::Device(id), wire::GrantScope::SshUse { .. }) =
                (&change.scope.principal, &change.scope.scope)
            {
                let _ = self.visibility.send(Some(id.clone()));
            }
        };
        let drain = if change.granted {
            None
        } else {
            let mut state = self.state.lock().expect("Profile grant revocation");
            let drain = state.gates.get_mut(&change.scope).map(Gate::close);
            if drain.is_some() {
                invalidate();
            }
            drain
        };
        let Some(committed) = self
            .domain
            .global::<GrantDocument>()
            .map_err(rsi_storage_domain::storage_error)?
            .set_if_fits(GrantDocument(document), wire::MAXIMUM_REPLY_BYTES)
            .await
            .map_err(rsi_storage_domain::storage_error)?
        else {
            return Ok(Err(Failure::Busy));
        };
        {
            let mut state = self.state.lock().expect("Profile grant publication");
            state.document = committed.clone();
            if change.granted && !state.closed {
                if !state.gates.get(&change.scope).is_some_and(|gate| gate.open) {
                    invalidate();
                }
                state
                    .gates
                    .entry(change.scope)
                    .and_modify(Gate::reopen)
                    .or_insert_with(Gate::open);
            } else {
                state.gates.remove(&change.scope);
            }
        }
        drop(writer);
        drop(current);
        if let Some(drain) = drain {
            drain.wait().await;
        }
        Ok(Ok(committed))
    }
}

impl super::State {
    pub(super) fn fill_allowed(&self, page: &mut wire::Catalog) {
        if self.closed {
            return;
        }
        if matches!(page.principal, Principal::Agent(_)) {
            for leaf in &mut page.leaves {
                leaf.allowed = vec![
                    wire::ChangeKind::Enable,
                    wire::ChangeKind::Disable,
                    wire::ChangeKind::Configuration,
                ];
            }
            return;
        }
        // One root and profile per sorted page. Grant order supplies operation order.
        for (grant, gate) in &self.gates {
            if !gate.open || grant.principal != page.principal {
                continue;
            }
            if let wire::GrantScope::Profile { target, operation } = &grant.scope
                && let Ok(index) = page.leaves.binary_search_by(|leaf| leaf.target.cmp(target))
            {
                page.leaves[index].allowed.push(*operation);
            }
        }
    }
}
