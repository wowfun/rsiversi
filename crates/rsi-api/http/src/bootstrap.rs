//! Optional, explicitly supplied browser launch exchange and single-document bootstrap.
use rsi_api_protocol::Result;
use rsi_credentials_protocol::SecretValue;

/// Authenticated connection selected by the HTTP listener.
#[derive(Debug, serde::Serialize)]
pub struct BootstrapIdentity<'a> {
    pub(crate) endpoint_id: &'a rsi_api_protocol::EndpointId,
    pub(crate) device_id: &'a rsi_api_protocol::DeviceId,
    pub(crate) host_epoch: &'a rsi_api_protocol::HostEpoch,
}

/// Encoded connection bootstrap and optional closed first-paint theme.
#[derive(Debug)]
pub struct BrowserBootstrapData {
    pub(crate) json: String,
    pub(crate) theme: &'static str,
}

impl BootstrapIdentity<'_> {
    /// Encodes the borrowed profile and manifest with the connection identity.
    pub fn encode<P: serde::Serialize, M: serde::Serialize>(
        self,
        profile_preferences: Option<&P>,
        boot_manifest: Option<&M>,
        theme: Option<&str>,
    ) -> Result<BrowserBootstrapData> {
        #[derive(serde::Serialize)]
        struct Payload<'a, P, M> {
            #[serde(flatten)]
            identity: BootstrapIdentity<'a>,
            #[serde(skip_serializing_if = "Option::is_none")]
            profile_preferences: Option<&'a P>,
            #[serde(skip_serializing_if = "Option::is_none")]
            boot_manifest: Option<&'a M>,
        }
        let payload = Payload {
            identity: self,
            profile_preferences,
            boot_manifest,
        };
        let json = rsi_counters::observe!(Serialization, serde_json::to_string(&payload))
            .map_err(|_| rsi_api_protocol::ApiError::Backend("bootstrap encoding failed".into()))?;
        let theme = match theme {
            Some("light") => " data-theme=\"light\"",
            Some("dark") => " data-theme=\"dark\"",
            _ => "",
        };
        Ok(BrowserBootstrapData { json, theme })
    }

    pub(crate) async fn resolve(
        self,
        provider: Option<&dyn BrowserSessionBootstrap>,
    ) -> Result<BrowserBootstrapData> {
        match provider {
            Some(provider) => provider.bootstrap_data(self).await,
            None => self.encode::<(), ()>(None, None, None),
        }
    }
}

/// Optional application enrichment for the authenticated root, browser bootstrap and login.
#[async_trait::async_trait]
pub trait BrowserSessionBootstrap: std::fmt::Debug + Send + Sync + 'static {
    /// Adds non-secret preferences and active module metadata to the response.
    async fn bootstrap_data(&self, identity: BootstrapIdentity<'_>)
    -> Result<BrowserBootstrapData>;
}

/// Optional product-supplied single-document bootstrap provider for HTTP listeners.
#[derive(Debug)]
pub struct BrowserSessionBootstrapContract;
impl rsi_meta::LocalContract for BrowserSessionBootstrapContract {
    const KEY: &'static str = "rsi.http.browser-session-bootstrap";
    type Service = dyn BrowserSessionBootstrap;
}

/// Resolves the deployment's durable browser principal after cookie authentication.
#[async_trait::async_trait]
pub trait BrowserOwner: std::fmt::Debug + Send + Sync + 'static {
    /// Returns the identity used for browser-owned application state and grants.
    async fn owner_id(&self) -> rsi_api_protocol::Result<rsi_api_protocol::DeviceId>;
}
/// Optional product-supplied browser principal for HTTP listeners.
#[derive(Debug)]
pub struct BrowserOwnerContract;
impl rsi_meta::LocalContract for BrowserOwnerContract {
    const KEY: &'static str = "rsi.http.browser-owner";
    type Service = dyn BrowserOwner;
}

/// Application-owned one-use launch authority, never device administration.
/// The returned device credential is consumed only by the HTTP cookie adapter.
pub trait BrowserBootstrap: std::fmt::Debug + Send + Sync + 'static {
    /// Atomically consumes a ticket or rejects expired or retired authority.
    /// HTTP lends the validated 64-character lowercase hex header for this call.
    /// Treat it as secret and never log it.
    fn redeem(&self, ticket: &str) -> Result<std::sync::Arc<SecretValue>>;
}
