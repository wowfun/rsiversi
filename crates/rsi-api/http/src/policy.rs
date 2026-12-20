use rsi_api_protocol::{ApiError, Result};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, path::PathBuf};

/// Validated canonical HTTP Origin of an explicitly owned loopback frontend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoopbackBrowserOrigin(String);
impl LoopbackBrowserOrigin {
    /// Validates an origin before the application supplies local proxy authority.
    pub fn new(origin: String) -> Result<Self> {
        let config = HttpConfig {
            bind: ([127, 0, 0, 1], 0).into(),
            public_origin: origin,
            tls: None,
            allow_loopback_http: true,
        };
        if config.validated_authority()?.port_u16() == Some(0) {
            return Err(ApiError::Invalid(
                "frontend origin requires a bound port".into(),
            ));
        }
        Ok(Self(config.public_origin))
    }
    /// Returns the admitted exact Origin, without accepting forwarded overrides.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Optional local frontend owned for the lifetime of the listener.
#[derive(Clone, Debug)]
pub enum LoopbackFrontend {
    /// An application-owned proxy with its own exact Origin.
    Proxy(LoopbackBrowserOrigin),
    /// An embedded application using the platform's local IPC endpoint.
    WebView,
}

/// Explicit PEM assets for production TLS; configuration contains paths, never keys.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TlsFiles {
    /// PEM certificate chain, at most 1 MiB.
    pub certificate: PathBuf,
    /// PEM private key, at most 1 MiB.
    pub key: PathBuf,
}
/// Explicit listener and browser trust policy.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    /// Requested native listening address.
    pub bind: SocketAddr,
    /// Exact externally served origin, including any non-default port.
    pub public_origin: String,
    /// Production certificates; absent only for explicit loopback development.
    pub tls: Option<TlsFiles>,
    /// Explicit opt-in to insecure loopback development HTTP.
    #[serde(default)]
    pub allow_loopback_http: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Policy {
    pub origin: std::sync::Arc<crate::AssetOrigin>,
    pub authority: String,
    pub secure: bool,
    pub cookie_name: String,
}
impl HttpConfig {
    /// Validates the trust boundary before opening a socket or TLS file.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        self.validated_authority().map(|_| ())
    }

    pub(crate) fn admit(self) -> Result<ListenerConfig> {
        rsi_counters::observe!(Verification);
        Ok(ListenerConfig {
            authority: self.validated_authority()?,
            bind: self.bind,
            tls: self.tls,
        })
    }

    fn validated_authority(&self) -> Result<http::uri::Authority> {
        rsi_counters::observe!(Budgets);
        if self.public_origin.len() > 2048 {
            return Err(ApiError::Invalid("public origin is too long".into()));
        }
        let canonical = url::Url::parse(&self.public_origin)
            .map_err(|_| ApiError::Invalid("public origin is invalid".into()))?;
        if canonical.origin().ascii_serialization() != self.public_origin {
            return Err(ApiError::Invalid(
                "public origin must be a canonical scheme and authority".into(),
            ));
        }
        if self.tls.is_some() {
            if self.allow_loopback_http || canonical.scheme() != "https" {
                return Err(ApiError::Invalid(
                    "TLS requires an HTTPS origin and no insecure opt-in".into(),
                ));
            }
        } else if !self.allow_loopback_http
            || !self.bind.ip().is_loopback()
            || canonical.scheme() != "http"
            || !matches!(
                canonical.host_str(),
                Some("localhost" | "127.0.0.1" | "[::1]")
            )
        {
            return Err(ApiError::Invalid(
                "HTTP requires explicit loopback development configuration".into(),
            ));
        }
        canonical[url::Position::BeforeHost..url::Position::AfterPort]
            .parse()
            .map_err(|_| ApiError::Invalid("public origin requires an HTTP authority".into()))
    }
}

pub(crate) struct ListenerConfig {
    pub bind: SocketAddr,
    pub authority: http::uri::Authority,
    pub tls: Option<TlsFiles>,
}

pub(crate) fn one<'a>(headers: &'a http::HeaderMap, name: &str) -> Result<Option<&'a str>> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .map(|value| value.to_str().map_err(|_| ApiError::Unauthorized))
        .transpose()?;
    if values.next().is_some() {
        return Err(ApiError::Unauthorized);
    }
    Ok(value)
}

#[test]
fn browser_authority_uses_the_bound_socket_or_the_validated_frontend() {
    for (address, expected) in [
        ("127.0.0.1:80", "http://127.0.0.1"),
        ("[::1]:80", "http://[::1]"),
        ("127.0.0.1:8080", "http://127.0.0.1:8080"),
    ] {
        let address = address.parse().unwrap();
        assert_eq!(Policy::loopback(address, None).origin.as_str(), expected);
        let frontend = LoopbackBrowserOrigin::new("http://[::1]:8888".into()).unwrap();
        assert_eq!(
            Policy::loopback(address, Some(&LoopbackFrontend::Proxy(frontend.clone())))
                .origin
                .as_str(),
            frontend.as_str()
        );
    }
    for invalid in [
        "http://localhost:0",
        "http://127.0.0.1:80",
        "http://remote.test",
        "https://localhost",
    ] {
        assert!(LoopbackBrowserOrigin::new(invalid.into()).is_err());
    }
}

impl Policy {
    pub(crate) fn loopback(address: SocketAddr, frontend: Option<&LoopbackFrontend>) -> Self {
        if let Some(LoopbackFrontend::Proxy(origin)) = frontend {
            return Self::new(&origin.as_str()["http://".len()..], false, false);
        }
        let authority = address.to_string();
        Self::new(
            authority.strip_suffix(":80").unwrap_or(&authority),
            false,
            matches!(frontend, Some(LoopbackFrontend::WebView)),
        )
    }

    pub(crate) fn new(authority: &str, secure: bool, webview: bool) -> Self {
        use sha2::{Digest, Sha256};
        Self {
            origin: std::sync::Arc::new(crate::AssetOrigin::admitted(
                format!("{}://{authority}", if secure { "https" } else { "http" }),
                webview,
            )),
            authority: authority.into(),
            secure,
            cookie_name: format!(
                "rsi-device-{}",
                hex::encode(rsi_counters::observe!(
                    Hashing,
                    Sha256::digest(authority.as_bytes())
                ))
            ),
        }
    }

    pub fn fence(
        &self,
        headers: &http::HeaderMap,
        uri: &http::Uri,
        version: http::Version,
    ) -> Result<()> {
        let host = one(headers, "host")?;
        if version == http::Version::HTTP_2 {
            if !self.secure
                || uri.scheme_str() != Some("https")
                || uri.authority().map(http::uri::Authority::as_str)
                    != Some(self.authority.as_str())
                || host.is_some_and(|host| host != self.authority)
            {
                return Err(ApiError::Unauthorized);
            }
        } else if host != Some(self.authority.as_str()) {
            return Err(ApiError::Unauthorized);
        }
        if one(headers, "origin")?.is_some_and(|origin| origin != self.origin.as_str()) {
            return Err(ApiError::Unauthorized);
        }
        Ok(())
    }
    pub fn browser(&self, headers: &http::HeaderMap) -> Result<()> {
        if one(headers, "origin")? != Some(self.origin.as_str())
            || one(headers, "x-rsi-csrf")? != Some("1")
        {
            return Err(ApiError::Unauthorized);
        }
        Ok(())
    }
}
