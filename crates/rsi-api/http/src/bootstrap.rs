//! Optional, explicitly supplied browser launch exchange and single-document bootstrap.
use rsi_api_protocol::Result;
use rsi_credentials_protocol::SecretValue;

/// Non-secret workbench preferences and module manifest delivered to an authenticated browser.
#[derive(Clone, Debug, Default)]
pub struct BrowserBootstrapData {
    /// Accepted `rsi.client` settings snapshot, if available.
    pub profile_preferences: Option<serde_json::Value>,
    /// Active `WebBootManifest` JSON value, if available.
    pub boot_manifest: Option<serde_json::Value>,
}

/// Optional application-owned enrichment for authenticated `GET /`, `/api/v2/browser-bootstrap`, and `/api/v2/login`.
#[async_trait::async_trait]
pub trait BrowserSessionBootstrap: std::fmt::Debug + Send + Sync + 'static {
    /// Returns the non-secret preferences and active module manifest for an authenticated browser.
    async fn bootstrap_data(&self) -> BrowserBootstrapData;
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
