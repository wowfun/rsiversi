//! Standard product selection of complete native or SSH execution providers.
use async_trait::async_trait;
use rsi_api_protocol::{ApiError, CallOrigin};
use rsi_execution::{
    ExecutionAdmission, ExecutionAdmissionKind, ExecutionLease, ExecutionLocation,
    ExecutionOperation, ExecutionProvider, ExecutionResolver, ExecutionResolverContract,
    ResolvedProgram,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

pub(crate) fn register(
    builder: &mut crate::StandardAddonBuilder,
    programs: Arc<BTreeMap<String, ResolvedProgram>>,
) -> rsi_host::Result<()> {
    builder.register_local_contract::<ExecutionResolverContract>()?;
    builder.register_linked(
        "rsi.execution.access",
        env!("CARGO_PKG_VERSION"),
        rsi_meta::UpdateMode::RestartRequired,
        Arc::new(Factory { programs }),
    )?;
    builder.register_fragment(rsi_host::ProfileFragment::new(
        "rsi.standard.execution-access",
        [rsi_host::ProfileEntry::new(
            "rsi.execution.access",
            "rsi.execution.access",
            ConfigValue::Null,
        )],
    ))?;
    Ok(())
}
#[derive(Debug)]
struct Factory {
    programs: Arc<BTreeMap<String, ResolvedProgram>>,
}
#[async_trait]
impl PluginFactory for Factory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "Execution resolver requires null configuration".into(),
            ));
        }
        let plan = PreparedActivation::unchanged()
            .requiring_local::<rsi_api_protocol::ConnectionDescriptionContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>()
            .requiring_local::<rsi_process::ProcessContract>()
            .requiring_local::<rsi_process::DuplexProcessContract>()
            .requiring_local::<rsi_process::PtyProcessContract>()
            .requiring_local::<rsi_files_protocol::FilesContract>();
        Ok(plan)
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let local = rsi_execution_local::provider(
            plan.local::<rsi_api_protocol::ConnectionDescriptionContract>()?
                .host_epoch
                .clone(),
            rsi_execution_local::NativeCapabilities {
                sandbox: plan.local::<rsi_sandbox::SandboxContract>()?,
                process: plan.local::<rsi_process::ProcessContract>()?,
                duplex: plan.local::<rsi_process::DuplexProcessContract>()?,
                pty: plan.local::<rsi_process::PtyProcessContract>()?,
                files: plan.local::<rsi_files_protocol::FilesContract>()?,
            },
            Arc::clone(&self.programs),
        )
        .map_err(|_| MetaError::Activation("Local execution provider unavailable".into()))?;
        let slots = Arc::new(ExecutionSlots::new(64));
        let owner = Arc::new(Resolver {
            local,
            slots: slots.clone(),
            #[cfg(all(target_os = "linux", feature = "full"))]
            context: plan.context().clone(),
        });
        let supply = plan
            .context()
            .provide_local::<ExecutionResolverContract>(owner)?;
        plan.defer(
            "withdraw execution resolver",
            Box::new(move || {
                Box::pin(async move {
                    slots.close();
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
#[derive(Debug)]
struct Resolver {
    local: ExecutionProvider,
    slots: Arc<ExecutionSlots>,
    #[cfg(all(target_os = "linux", feature = "full"))]
    context: rsi_meta::Context,
}
impl Resolver {
    #[cfg(all(target_os = "linux", feature = "full"))]
    fn ssh(&self) -> Option<Arc<crate::ssh_targets::Manager>> {
        self.context.lookup_local::<crate::ssh_targets::Contract>()
    }
}
impl ExecutionResolver for Resolver {
    #[cfg(all(target_os = "linux", feature = "full"))]
    fn visibility_changes(
        &self,
        origin: &CallOrigin,
    ) -> futures_util::stream::BoxStream<'static, ()> {
        use tokio::sync::broadcast::error::RecvError;
        let context = self.context.clone();
        let mut registry = context.runtime().subscribe();
        let credential = match origin {
            CallOrigin::Device(device) => Some(device.credential_id().clone()),
            CallOrigin::Local | CallOrigin::Ingress(_) => None,
        };
        let observe = |owner: Arc<crate::ssh_targets::Manager>| {
            (Arc::downgrade(&owner), owner.visibility_changes())
        };
        let mut grants = self.ssh().map(observe);
        Box::pin(async_stream::stream! {
            loop {
                tokio::select! {
                    publication = registry.changed() => {
                        if publication.is_err() { break; }
                        let current = context.lookup_local::<crate::ssh_targets::Contract>();
                        match (&grants, &current) {
                            (None, None) => continue,
                            (Some((old, _)), Some(new)) if old.as_ptr() == Arc::as_ptr(new) => continue,
                            _ => grants = current.map(observe),
                        }
                    }
                    update = async { grants.as_mut().expect("observing SSH grants").1.recv().await }, if grants.is_some() => {
                        match update {
                            Ok(Some(id)) if credential.as_ref() != Some(&id) => continue,
                            Err(RecvError::Closed) => grants = None,
                            Err(RecvError::Lagged(_)) => {
                                // The fresh snapshot covers all changes through resubscription.
                                grants = context.lookup_local::<crate::ssh_targets::Contract>().map(observe);
                            }
                            Ok(_) => {}
                        }
                    }
                }
                yield ();
            }
        })
    }
    fn visibility(
        &self,
        origin: &CallOrigin,
    ) -> rsi_api_protocol::Result<rsi_execution::ExecutionVisibility> {
        self.slots.check_local(origin).map_err(process_error)?;
        let local = self.slots.scope().map_err(process_error)?;
        #[cfg(all(target_os = "linux", feature = "full"))]
        if let Some(ssh) = self.ssh() {
            return ssh.visibility(origin, local);
        }
        Ok(rsi_execution::ExecutionVisibility::new(
            rsi_execution::ExecutionLocations::only(std::collections::BTreeSet::from([
                ExecutionLocation::Local,
            ]))
            .map_err(|_| ApiError::Capacity)?,
            ExecutionOperation::new(local),
        ))
    }
    fn admit_for(
        &self,
        origin: &CallOrigin,
        location: &ExecutionLocation,
        kind: ExecutionAdmissionKind,
    ) -> rsi_api_protocol::Result<ExecutionOperation> {
        match location {
            ExecutionLocation::Local => self.slots.local(origin, kind).map_err(process_error),
            ExecutionLocation::Ssh { .. } if self.slots.scopes.is_closed() => {
                Err(ApiError::ShuttingDown)
            }
            #[cfg(all(target_os = "linux", feature = "full"))]
            ExecutionLocation::Ssh { target } => match self.ssh() {
                Some(ssh) => ssh.admit(origin, target, kind),
                None => Err(ApiError::Unavailable),
            },
            #[cfg(not(all(target_os = "linux", feature = "full")))]
            ExecutionLocation::Ssh { .. } => Err(ApiError::Unavailable),
        }
    }
    fn lease(
        &self,
        origin: CallOrigin,
        location: &ExecutionLocation,
    ) -> rsi_api_protocol::Result<ExecutionLease> {
        match location {
            ExecutionLocation::Local => self
                .local
                .lease(Arc::new(LocalAdmission {
                    origin,
                    slots: self.slots.clone(),
                }))
                .map_err(process_error),
            ExecutionLocation::Ssh { .. } if self.slots.scopes.is_closed() => {
                Err(ApiError::ShuttingDown)
            }
            #[cfg(all(target_os = "linux", feature = "full"))]
            ExecutionLocation::Ssh { target } => match self.ssh() {
                Some(ssh) => ssh.lease(origin, target),
                None => Err(ApiError::Unavailable),
            },
            #[cfg(not(all(target_os = "linux", feature = "full")))]
            ExecutionLocation::Ssh { .. } => Err(ApiError::Unavailable),
        }
    }
}
#[derive(Debug)]
pub(super) struct ExecutionSlots {
    scopes: Arc<Semaphore>,
    operations: Arc<Semaphore>,
}
impl ExecutionSlots {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            scopes: Arc::new(Semaphore::new(capacity)),
            operations: Arc::new(Semaphore::new(capacity)),
        }
    }
    fn close(&self) {
        self.scopes.close();
        self.operations.close();
    }
    fn check_local(&self, origin: &CallOrigin) -> rsi_process::Result<()> {
        if self.scopes.is_closed() {
            return Err(rsi_process::ProcessError::ShuttingDown);
        }
        if origin.is_revoked() {
            return Err(rsi_process::ProcessError::Api(ApiError::Unauthorized));
        }
        Ok(())
    }
    fn local(
        &self,
        origin: &CallOrigin,
        kind: ExecutionAdmissionKind,
    ) -> rsi_process::Result<ExecutionOperation> {
        self.check_local(origin)?;
        self.admit(kind, ())
    }
    fn acquire(slots: &Arc<Semaphore>) -> rsi_process::Result<OwnedSemaphorePermit> {
        slots
            .clone()
            .try_acquire_owned()
            .map_err(|error| match error {
                TryAcquireError::Closed => rsi_process::ProcessError::ShuttingDown,
                TryAcquireError::NoPermits => rsi_process::ProcessError::Capacity,
            })
    }
    pub(super) fn scope(&self) -> rsi_process::Result<OwnedSemaphorePermit> {
        Self::acquire(&self.scopes)
    }
    pub(super) fn admit(
        &self,
        kind: ExecutionAdmissionKind,
        grant: impl Send + Sync + 'static,
    ) -> rsi_process::Result<ExecutionOperation> {
        let permit = match kind {
            ExecutionAdmissionKind::Scope => self.scope()?,
            ExecutionAdmissionKind::Operation => Self::acquire(&self.operations)?,
            ExecutionAdmissionKind::Publication => return Ok(ExecutionOperation::new(grant)),
        };
        Ok(ExecutionOperation::new((permit, grant)))
    }
}

#[derive(Debug)]
struct LocalAdmission {
    origin: CallOrigin,
    slots: Arc<ExecutionSlots>,
}
impl ExecutionAdmission for LocalAdmission {
    fn admit(&self, kind: ExecutionAdmissionKind) -> rsi_process::Result<ExecutionOperation> {
        self.slots.local(&self.origin, kind)
    }
}
fn process_error(error: rsi_process::ProcessError) -> ApiError {
    match error {
        rsi_process::ProcessError::Api(error) => error,
        rsi_process::ProcessError::Capacity => ApiError::Capacity,
        rsi_process::ProcessError::ShuttingDown => ApiError::ShuttingDown,
        _ => ApiError::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_api_protocol::{AuthenticatedDevice, DeviceId};
    use tokio_util::sync::CancellationToken;

    #[test]
    fn local_admission_revokes_new_work_without_releasing_an_accepted_operation() {
        let revoked = CancellationToken::new();
        let slots = Arc::new(ExecutionSlots::new(1));
        let gate = LocalAdmission {
            origin: CallOrigin::Device(AuthenticatedDevice::new(
                DeviceId::from_bytes([1; 16]),
                revoked.clone(),
            )),
            slots: slots.clone(),
        };
        let accepted = gate.admit(ExecutionAdmissionKind::Scope).unwrap();
        assert!(matches!(
            gate.admit(ExecutionAdmissionKind::Scope),
            Err(rsi_process::ProcessError::Capacity)
        ));
        let io = gate.admit(ExecutionAdmissionKind::Operation).unwrap();
        assert!(matches!(
            gate.admit(ExecutionAdmissionKind::Operation),
            Err(rsi_process::ProcessError::Capacity)
        ));
        drop(gate.admit(ExecutionAdmissionKind::Publication).unwrap());
        drop(io);
        revoked.cancel();
        assert!(matches!(
            slots.local(&gate.origin, ExecutionAdmissionKind::Publication),
            Err(rsi_process::ProcessError::Api(ApiError::Unauthorized))
        ));
        assert!(matches!(
            gate.admit(ExecutionAdmissionKind::Scope),
            Err(rsi_process::ProcessError::Api(ApiError::Unauthorized))
        ));
        assert_eq!(slots.scopes.available_permits(), 0);
        drop(accepted);
        assert_eq!(slots.scopes.available_permits(), 1);
        let local = LocalAdmission {
            origin: CallOrigin::Local,
            slots,
        };
        let accepted = local.admit(ExecutionAdmissionKind::Scope).unwrap();
        local.slots.close();
        for kind in [
            ExecutionAdmissionKind::Publication,
            ExecutionAdmissionKind::Operation,
        ] {
            assert!(matches!(
                local.admit(kind),
                Err(rsi_process::ProcessError::ShuttingDown)
            ));
        }
        assert!(matches!(
            local.admit(ExecutionAdmissionKind::Scope),
            Err(rsi_process::ProcessError::ShuttingDown)
        ));
        assert_eq!(local.slots.scopes.available_permits(), 0);
        drop(accepted);
        assert_eq!(local.slots.scopes.available_permits(), 1);
    }
}
