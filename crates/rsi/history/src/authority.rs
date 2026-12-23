use rsi_agent_turn_protocol::AgentCallerAuthority;
use rsi_api_protocol::{ApiError, CallOrigin, Result};
use rsi_execution::{
    ExecutionAdmissionKind, ExecutionCoordinates, ExecutionOperation, ExecutionResolver,
};

/// Trusted request authority, independent of any durable history identity or cache entry.
#[derive(Clone, Debug)]
pub enum HistoryAuthority {
    /// Actual authenticated ingress origin, checked against the requested location.
    Caller(CallOrigin),
    /// The exact live Tool caller, restricted to its immutable workspace.
    Agent(std::sync::Arc<AgentCallerAuthority>),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Principal {
    Local,
    Device(rsi_api_protocol::DeviceId),
    Ingress(String),
    Agent(rsi_agent_session_protocol::SessionId),
}

impl Principal {
    pub(super) fn digest(&self) -> String {
        use sha2::{Digest as _, Sha256};
        use std::sync::{Mutex, OnceLock};

        if matches!(self, Self::Local) {
            static LOCAL_DIGEST: OnceLock<String> = OnceLock::new();
            return LOCAL_DIGEST
                .get_or_init(|| {
                    rsi_counters::observe!(Fingerprinting);
                    hex::encode(
                        rsi_counters::observe!(Hashing, Sha256::new())
                            .chain_update("local")
                            .finalize(),
                    )
                })
                .clone();
        }
        static CACHE: OnceLock<Mutex<Vec<(Principal, String)>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::with_capacity(16)));
        if let Ok(entries) = cache.lock()
            && let Some((_, digest)) = entries.iter().find(|(principal, _)| principal == self)
        {
            return digest.clone();
        }
        rsi_counters::observe!(Fingerprinting);
        let (prefix, id) = match self {
            Self::Local => ("local", ""),
            Self::Device(id) => ("device:", id.as_str()),
            Self::Ingress(label) => ("ingress:", label.as_str()),
            Self::Agent(id) => ("agent:", id.as_str()),
        };
        let digest = hex::encode(
            rsi_counters::observe!(Hashing, Sha256::new())
                .chain_update(prefix)
                .chain_update(id)
                .finalize(),
        );
        if let Ok(mut entries) = cache.lock() {
            if let Some((_, existing)) = entries.iter().find(|(principal, _)| principal == self) {
                return existing.clone();
            }
            if entries.len() >= 16 {
                entries.remove(0);
            }
            entries.push((self.clone(), digest.clone()));
        }
        digest
    }
}

impl HistoryAuthority {
    pub(super) fn principal(&self) -> Principal {
        match self {
            Self::Caller(CallOrigin::Local) => Principal::Local,
            Self::Caller(CallOrigin::Device(device)) => Principal::Device(device.id.clone()),
            Self::Caller(CallOrigin::Ingress(ingress)) => {
                Principal::Ingress(ingress.provenance_label())
            }
            Self::Agent(caller) => Principal::Agent(caller.session_id().clone()),
        }
    }
    pub(super) fn narrow(&self, scope: &rsi_history_api::QueryScope) -> Result<()> {
        if let Self::Agent(caller) = self {
            let workspace = rsi_workspace_protocol::WorkspaceKey::from_coordinates(
                caller.header().coordinates(),
            );
            let allowed = match scope {
                rsi_history_api::QueryScope::Workspace {
                    workspace: requested,
                } => *requested == workspace,
                rsi_history_api::QueryScope::Conversation { source } => {
                    source.workspace == workspace
                }
                rsi_history_api::QueryScope::AccessibleHost => false,
            };
            if !allowed {
                return Err(ApiError::Unauthorized);
            }
        }
        self.check_revocation()
    }
    pub(super) fn check_revocation(&self) -> Result<()> {
        if let Self::Caller(origin) = self
            && origin.is_revoked()
        {
            return Err(ApiError::Unauthorized);
        }
        Ok(())
    }
    pub(super) fn recheck(
        &self,
        resolver: &dyn ExecutionResolver,
        coordinates: &ExecutionCoordinates,
    ) -> Result<()> {
        self.admit(resolver, coordinates, ExecutionAdmissionKind::Publication)
            .map(drop)
    }

    pub(super) fn admit(
        &self,
        resolver: &dyn ExecutionResolver,
        coordinates: &ExecutionCoordinates,
        kind: ExecutionAdmissionKind,
    ) -> Result<ExecutionOperation> {
        match self {
            Self::Caller(origin) => resolver.admit_for(origin, coordinates.location(), kind),
            Self::Agent(caller) => {
                if caller.header().coordinates() != coordinates {
                    return Err(ApiError::Unauthorized);
                }
                match caller.execution() {
                    Some(execution) => execution.admit_for(kind).map_err(|error| match error {
                        rsi_process::ProcessError::Capacity => ApiError::Capacity,
                        _ => ApiError::Unauthorized,
                    }),
                    None => Err(ApiError::Unauthorized),
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "authority_tests.rs"]
mod tests;
