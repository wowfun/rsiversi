use crate::transport::LocalTransport;
use async_trait::async_trait;
use rsi_api_client::ClientConnection;
use rsi_api_protocol::{
    ApiClient, ApiClientContract, ApiError, ApiOutput, ByteBudget, ConnectionDescription,
    EndpointId, HostEpoch, LocalCompatibilityKey, OperationClass, OperationSpec, Result,
    RetainedBytes,
};
use rsi_meta::{
    ActivationPlan, ConfigValue, Execution, MetaError, PluginFactory, PreparedActivation,
};
use std::sync::Arc;

/// Explicit native endpoint and exact deployment-selection fences.
#[derive(Clone, Debug)]
pub struct UdsClientConfig {
    /// Absolute private Unix socket path selected by the product owner.
    #[cfg(unix)]
    pub socket: std::path::PathBuf,
    /// Local named pipe admitted when selecting the service.
    #[cfg(windows)]
    pub socket: crate::PipeName,
    /// Expected persisted deployment identity.
    pub endpoint_id: EndpointId,
    /// Expected running generation, checked before client publication.
    pub host_epoch: HostEpoch,
    /// Opaque local build/launch fence derived by the product.
    pub compatibility: LocalCompatibilityKey,
    /// Expected Windows server PID, verified on every native connection.
    #[cfg(windows)]
    pub process_id: u32,
    /// Expected Windows process creation time, fencing PID reuse.
    #[cfg(windows)]
    pub process_start_token: String,
}
impl UdsClientConfig {
    /// Checks the native Unix address or the Windows process generation before connecting.
    pub fn validate(&self) -> Result<()> {
        #[cfg(unix)]
        {
            if !self.socket.is_absolute() {
                return Err(ApiError::Invalid(
                    "Unix socket path must be absolute".into(),
                ));
            }
            std::os::unix::net::SocketAddr::from_pathname(&self.socket)
                .map(|_| ())
                .map_err(|error| ApiError::Invalid(format!("invalid Unix socket path: {error}")))
        }
        #[cfg(windows)]
        {
            if self.process_id == 0
                || self.process_start_token.is_empty()
                || self.process_start_token.len() > 20
                || !self
                    .process_start_token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit())
            {
                return Err(ApiError::Invalid("invalid local process identity".into()));
            }
            Ok(())
        }
    }
}

/// Shared client owner using one same-UID Unix stream per API exchange.
#[derive(Debug)]
pub struct UdsClient(
    ClientConnection,
    #[cfg(feature = "test-support")] Arc<crate::measurement::Measurement>,
);
impl UdsClient {
    /// Negotiates the selected deployment before any domain call can be issued.
    pub async fn connect(execution: Execution, config: UdsClientConfig) -> Result<Self> {
        Self::open(execution, UdsClientFactory::try_from(config)?).await
    }
    async fn open(
        execution: Execution,
        UdsClientFactory { config, negotiated }: UdsClientFactory,
    ) -> Result<Self> {
        #[cfg(feature = "test-support")]
        let measurement = Arc::new(crate::measurement::Measurement::default());
        let transport = Arc::new(LocalTransport {
            #[cfg(feature = "test-support")]
            measurement: measurement.clone(),
            config,
            execution: execution.clone(),
        });
        let connection = if let Some(description) = negotiated {
            ClientConnection::from_negotiated(execution, transport, description)?
        } else {
            let expected = transport.config.host_epoch.clone();
            let endpoint = transport.config.endpoint_id.clone();
            let connection = ClientConnection::connect(execution, endpoint, transport).await?;
            if connection.description().host_epoch != expected {
                connection.close().await;
                return Err(ApiError::ShuttingDown);
            }
            connection
        };
        Ok(Self(
            connection,
            #[cfg(feature = "test-support")]
            measurement,
        ))
    }
    /// Drains report-only timing samples; storage is capped at 4096 exchanges.
    #[cfg(feature = "test-support")]
    pub fn take_measurements(&self) -> Vec<crate::ExchangeTiming> {
        self.1.take()
    }
    /// Fences local work without acquiring server shutdown authority.
    pub fn retire(&self) {
        self.0.retire();
    }
    /// Cancels and drains local waiters and observations, including unpolled streams.
    pub async fn close(&self) {
        self.0.close().await;
    }
}
#[async_trait]
impl ApiClient for UdsClient {
    fn description(&self) -> &ConnectionDescription {
        self.0.description()
    }
    async fn operations(&self) -> Result<rsi_api_protocol::OperationCatalog> {
        self.0.operations().await
    }
    async fn operation(&self, key: &rsi_api_protocol::OperationKey) -> Result<OperationSpec> {
        self.0.operation(key).await
    }
    fn input_budget(&self, class: OperationClass) -> ByteBudget {
        self.0.input_budget(class)
    }
    async fn call(&self, operation: &OperationSpec, input: RetainedBytes) -> Result<ApiOutput> {
        self.0.call(operation, input).await
    }
}

/// Local API endpoint bound to one native client Profile.
#[derive(Clone, Debug)]
pub struct UdsClientFactory {
    config: UdsClientConfig,
    negotiated: Option<ConnectionDescription>,
}

impl UdsClientFactory {
    /// Negotiates readiness once for the exact endpoint used on activation.
    pub async fn negotiate(execution: Execution, config: UdsClientConfig) -> Result<Self> {
        let mut factory = Self::try_from(config)?;
        let client = UdsClient::open(execution, factory.clone()).await?;
        factory.negotiated = Some(client.description().clone());
        client.close().await;
        Ok(factory)
    }
}

impl TryFrom<UdsClientConfig> for UdsClientFactory {
    type Error = ApiError;

    fn try_from(config: UdsClientConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            config,
            negotiated: None,
        })
    }
}

#[async_trait]
impl PluginFactory for UdsClientFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "bound local connection requires null configuration".into(),
            ));
        }
        Ok(PreparedActivation::unchanged())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        UdsClient::open(plan.context().runtime().execution().clone(), self.clone())
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?
            .publish(&plan)
    }
}

impl UdsClient {
    /// Supplies a negotiated client until this activation withdraws and drains it.
    pub fn publish(self, plan: &ActivationPlan) -> rsi_meta::Result<()> {
        let client = Arc::new(self);
        let cleanup = client.clone();
        plan.defer(
            "drain local API client",
            Box::new(move || {
                Box::pin(async move {
                    cleanup.close().await;
                    Ok(())
                })
            }),
        )?;
        let supply = plan.context().provide_local::<ApiClientContract>(client)?;
        plan.defer(
            "withdraw local API client",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
