use rsi_api_protocol::{ApiError, EndpointId, Result};
use rsi_credentials_protocol::CredentialRef;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::io::AsyncReadExt;

const MAX_CA_BYTES: usize = 1024 * 1024;

/// Explicit native connection configuration; credential contents never enter this value.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpClientConfig {
    /// Canonical scheme and authority selected by the operator.
    pub origin: String,
    /// Expected persisted deployment identity.
    pub endpoint_id: EndpointId,
    /// Existing Credentials address, resolved only during activation.
    pub credential: CredentialRef,
    /// Explicit extra certificate authority, at most 1 MiB of PEM.
    pub tls_ca: Option<PathBuf>,
    /// Explicit opt-in restricted to loopback HTTP.
    #[serde(default)]
    pub allow_loopback_http: bool,
}
/// One native HTTP connection selection, validated before credential resolution.
#[derive(Debug)]
pub struct HttpClientFactory {
    pub(crate) origin: reqwest::Url,
    pub(crate) endpoint_id: EndpointId,
    pub(crate) credential: CredentialRef,
    pub(crate) tls_ca: Option<PathBuf>,
}

impl TryFrom<HttpClientConfig> for HttpClientFactory {
    type Error = ApiError;

    fn try_from(config: HttpClientConfig) -> Result<Self> {
        if config.origin.len() > 2048 {
            return Err(ApiError::Invalid("origin exceeds bound".into()));
        }
        let url = reqwest::Url::parse(&config.origin)
            .map_err(|_| ApiError::Invalid("invalid API origin".into()))?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || url.as_str().strip_suffix('/') != Some(config.origin.as_str())
        {
            return Err(ApiError::Invalid(
                "API origin must be a canonical scheme and authority".into(),
            ));
        }
        match url.scheme() {
            "https" if !config.allow_loopback_http => {}
            "http"
                if config.allow_loopback_http
                    && config.tls_ca.is_none()
                    && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")) => {}
            _ => {
                return Err(ApiError::Invalid(
                    "HTTPS or explicit loopback HTTP is required".into(),
                ));
            }
        }
        Ok(Self {
            origin: url,
            endpoint_id: config.endpoint_id,
            credential: config.credential,
            tls_ca: config.tls_ca,
        })
    }
}
impl HttpClientFactory {
    pub(crate) async fn transport(&self) -> Result<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .http1_only()
            .pool_max_idle_per_host(0)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(std::time::Duration::from_secs(10));
        if let Some(path) = &self.tls_ca {
            let mut options = tokio::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
            let file = options
                .open(path)
                .await
                .map_err(|_| ApiError::Invalid("cannot open API CA file".into()))?;
            let metadata = file
                .metadata()
                .await
                .map_err(|_| ApiError::Invalid("cannot inspect API CA file".into()))?;
            let length = match usize::try_from(metadata.len()) {
                Ok(n) if metadata.is_file() && n <= MAX_CA_BYTES => n,
                _ => {
                    return Err(ApiError::Invalid(
                        "API CA must be a regular file of at most 1 MiB".into(),
                    ));
                }
            };
            let mut bytes = Vec::with_capacity(length + 1);
            file.take(MAX_CA_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| ApiError::Invalid("cannot read API CA file".into()))?;
            if bytes.len() > MAX_CA_BYTES {
                return Err(ApiError::Invalid("API CA grew beyond bound".into()));
            }
            let certificates = reqwest::Certificate::from_pem_bundle(&bytes)
                .map_err(|_| ApiError::Invalid("invalid API CA certificates".into()))?;
            if certificates.is_empty() {
                return Err(ApiError::Invalid("API CA contains no certificate".into()));
            }
            for certificate in certificates {
                builder = builder.add_root_certificate(certificate);
            }
        }
        let url = &self.origin;
        if url.scheme() == "http" && url.host_str() == Some("localhost") {
            builder = builder.resolve(
                "localhost",
                std::net::SocketAddr::from((
                    [127, 0, 0, 1],
                    url.port_or_known_default().expect("HTTP port"),
                )),
            );
        }
        builder
            .build()
            .map_err(|_| ApiError::Backend("cannot construct API transport".into()))
    }
}
