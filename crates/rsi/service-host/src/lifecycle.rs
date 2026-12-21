use crate::{HostOwnerMode, ServiceOwnerContract};
use async_trait::async_trait;
use rsi_api_protocol::HostGenerationContract;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
#[cfg(unix)]
use rsi_service_lifecycle::PublishedSocket;
use rsi_service_lifecycle::{
    LIFECYCLE_EXCHANGE_TIMEOUT, LifecycleControl, LifecycleIdentity, current_process_start_token,
    serve_lifecycle_connection,
};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// Local observation capability consumed by the daemon's process owner.
#[derive(Debug)]
pub struct LifecycleControlContract;
impl LocalContract for LifecycleControlContract {
    const KEY: &'static str = "rsi.service.lifecycle";
    type Service = LifecycleControl;
}

/// Ordinary plugin owning the independent lifecycle endpoint.
#[derive(Clone, Debug, Default)]
pub struct LifecycleFactory;

#[async_trait]
impl PluginFactory for LifecycleFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "lifecycle configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ServiceOwnerContract>()
            .requiring_local::<HostGenerationContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let owner = plan.local::<ServiceOwnerContract>()?;
        let identity = LifecycleIdentity {
            pid: std::process::id(),
            process_start_token: current_process_start_token().map_err(activation)?,
            mode: HostOwnerMode::Daemon,
            host_epoch: (*plan.local::<HostGenerationContract>()?).clone(),
            home_authority: Some(owner.home_authority().to_owned()),
            socket_path: Some(owner.paths().socket().into()),
        };
        let paths = owner.paths().lifecycle();
        #[cfg(unix)]
        let (listener, publication) = PublishedSocket::bind(&paths).map_err(activation)?;
        #[cfg(windows)]
        let listener = rsi_api_local_transport::PipeListener::bind(
            rsi_api_local_transport::PipeName::new(paths.socket()).map_err(activation)?,
        )
        .map_err(activation)?;
        let control = Arc::new(LifecycleControl::new());
        let observed = control.clone();
        let stop = CancellationToken::new();
        let stop_guard = stop.clone().drop_guard();
        let task = plan.context().runtime().execution().spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                let accepted = tokio::select! { biased;
                    () = stop.cancelled() => break,
                    _ = tasks.join_next(), if !tasks.is_empty() => continue,
                    accepted = listener.accept() => accepted,
                };
                #[cfg(unix)]
                let accepted = accepted.map(|(stream, _)| stream);
                let Ok(stream) = accepted else {
                    tokio::select! {
                        () = stop.cancelled() => break,
                        () = tokio::time::sleep(Duration::from_millis(50)) => {},
                    }
                    continue;
                };
                #[cfg(unix)]
                if !stream
                    .peer_cred()
                    .is_ok_and(|peer| peer.uid() == rustix::process::geteuid().as_raw())
                {
                    continue;
                }
                if tasks.len() == 32 {
                    continue;
                }
                let identity = identity.clone();
                let control = observed.clone();
                tasks.spawn(async move {
                    let _ = tokio::time::timeout(
                        LIFECYCLE_EXCHANGE_TIMEOUT,
                        serve_lifecycle_connection(stream, identity, &control),
                    )
                    .await;
                });
            }
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            drop(listener);
            #[cfg(unix)]
            drop(publication);
            drop(owner);
        });
        plan.defer(
            "stop lifecycle listener",
            Box::new(move || {
                Box::pin(async move {
                    drop(stop_guard);
                    task.await
                        .map_err(|_| "lifecycle listener failed".to_owned())
                })
            }),
        )?;
        plan.context()
            .provide_local::<LifecycleControlContract>(control)?;
        Ok(())
    }
}

fn activation(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}
