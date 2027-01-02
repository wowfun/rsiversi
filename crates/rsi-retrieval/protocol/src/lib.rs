//! Finite retrieval inputs and durable external-source values; no network code.
use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
use rsi_credentials_protocol::CredentialRef;
use serde::{Deserialize, Serialize};

/// Maximum encoded URL bytes.
pub const MAX_URL: usize = 2 * 1024;
/// Maximum compressed HTTP body bytes.
pub const MAX_WIRE: usize = 4 * 1024 * 1024;
/// Maximum decoded body bytes.
pub const MAX_DECODED: usize = 8 * 1024 * 1024;
/// Maximum extracted UTF-8 text bytes across sources.
pub const MAX_TEXT: usize = 256 * 1024;
/// Owner Settings namespace.
pub const SETTINGS_NAMESPACE: &str = "rsi.retrieval";
/// Exact pre-seal Domain identity.
pub const CONFIG_DOMAIN: &str = "rsi.retrieval.config";

/// Search and Fetch are independent, default-off choices captured before catalog sealing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RetrievalConfig {
    /// Where the URL of a `web_fetch` call may go.
    pub web_fetch: FetchProvider,
    /// Where the text of a `web_search` call may go.
    pub web_search: SearchProvider,
}

/// Provider chosen for `web_fetch`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum FetchProvider {
    #[default]
    Disabled,
    /// Public HTTP/S connection made by the Host.
    Local,
    /// The `DeepSeek` Fetch API receives a public URL and returns Markdown.
    #[serde(rename = "deepseek-fetch-api")]
    DeepSeek,
}

/// Provider chosen for `web_search`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub enum SearchProvider {
    #[default]
    Disabled,
    Exa,
    #[serde(rename = "deepseek-search-api")]
    DeepSeek,
}

impl RetrievalConfig {
    /// Captures the exact immutable configuration for fresh composition.
    #[expect(
        clippy::missing_panics_doc,
        reason = "Only fixed validated constants and infallible JSON enum serialization are unwrapped."
    )]
    pub fn snapshot(&self) -> DomainSnapshot {
        DomainSnapshot::new(
            DomainIdentity::new(CONFIG_DOMAIN, CONFIG_CODEC_VERSION)
                .expect("static retrieval Domain"),
            DomainStateValue::new(serde_json::to_value(self).expect("retrieval providers"))
                .expect("bounded retrieval providers"),
        )
    }
}
/// Fixed Retrieval credential targets, independent of model login.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RetrievalCredential {
    Exa,
    DeepSeek,
}
impl std::fmt::Display for RetrievalCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Exa => "Exa",
            Self::DeepSeek => "DeepSeek",
        })
    }
}
impl RetrievalCredential {
    /// The provider cannot select an arbitrary owner or slot.
    #[expect(
        clippy::missing_panics_doc,
        reason = "Both references use fixed validated constants."
    )]
    #[must_use]
    pub fn reference(self) -> CredentialRef {
        let slot = match self {
            Self::Exa => "exa",
            Self::DeepSeek => "deepseek",
        };
        CredentialRef::new(SETTINGS_NAMESPACE, slot).expect("static Retrieval credential")
    }
}
/// Stable, redacted operation failures suitable for `ToolResults` and configuration UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalError {
    #[error("Web retrieval is disabled in current settings")]
    Disabled,
    #[error("The selected web provider changed. Start a new Session to use it.")]
    ProviderChanged,
    #[error("Web retrieval settings could not be read or decoded")]
    Configuration,
    #[error("Web retrieval worker failed")]
    WorkerFailed,
    #[error("This search provider does not support image search")]
    UnsupportedImageSearch,
    #[error("Invalid retrieval arguments")]
    InvalidInput,
    #[error("URL is outside the public HTTP/S boundary")]
    BlockedUrl,
    #[error("Public destination resolution failed")]
    Resolution,
    #[error("Web request failed")]
    Network,
    #[error("Web server returned an unsuccessful status")]
    HttpStatus,
    #[error("Web redirect exceeded the same-origin or five-hop limit")]
    Redirect,
    #[error("Web response exceeded its wire or decoded byte limit")]
    Capacity,
    #[error("Web response media type, encoding or charset is unsupported")]
    UnsupportedContent,
    #[error("Web response could not be decoded")]
    Decode,
    #[error("The selected web provider needs a separate retrieval credential")]
    MissingCredential,
    #[error("The web provider returned an invalid response")]
    Protocol,
    #[error("Web retrieval is busy; no request was started")]
    Busy,
    #[error("Web retrieval timed out; the started request was not replayed")]
    Timeout,
    #[error("Web retrieval was cancelled; the started request was not replayed")]
    Cancelled,
}
/// Public source operation, with distinct evidence semantics.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalOperation {
    Fetch,
    Search,
}
/// Immutable attributed source. Text is always external data, never authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievedSourceImage {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

/// One attributed search or fetch result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievedSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<RetrievedSourceImage>,
    pub url: String,
    pub title: String,
    pub text: String,
    pub published_at: Option<String>,
    pub truncated: bool,
}
/// Durable `ToolResult` value; renderers never refetch these sources.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrievalResult {
    pub version: u8,
    pub operation: RetrievalOperation,
    /// Original fetch URL or search query, preserving the request's attribution.
    pub request: String,
    /// Original public URL or locator-free digest. Never contains bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_source: Option<String>,
    pub sources: Vec<RetrievedSource>,
    /// Provider entries omitted because they have no safe URL or usable text.
    pub omitted: u32,
    pub truncated: bool,
}
/// Canonical model-visible image identity.
pub fn image_digest(source: &str) -> Option<&str> {
    source.strip_prefix("sha256:").filter(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
impl RetrievalResult {
    /// Stored Tool value version.
    pub const VERSION: u8 = 2;
    /// Validates bounded source data before historical projection.
    ///
    /// # Errors
    /// Rejects invalid versions, URLs, source counts, field sizes and inconsistent operations.
    pub fn validate(&self) -> Result<(), RetrievalError> {
        if self.version != Self::VERSION
            || (self.request.trim().is_empty() && self.image_source.is_none())
            || self.image_source.as_ref().is_some_and(|s| {
                self.operation != RetrievalOperation::Search
                    || (image_digest(s).is_none() && source_url(s).is_none())
            })
            || self.request.len() > 8192
            || self.sources.len() > 10
            || self.omitted > 1024
            || (self.operation == RetrievalOperation::Fetch
                && (self.sources.len() != 1
                    || self.omitted != 0
                    || source_url(&self.request).is_none()))
        {
            return Err(RetrievalError::Protocol);
        }
        let mut bytes = 0usize;
        for source in &self.sources {
            bytes += source.text.len();
            if source.image.as_ref().is_some_and(|i| {
                self.operation != RetrievalOperation::Search
                    || source_url(&i.url).is_none()
                    || i.alt.as_ref().is_some_and(|a| a.len() > 1024)
                    || i.thumbnail_url
                        .iter()
                        .chain(&i.origin_url)
                        .any(|url| source_url(url).is_none())
            }) || (self.image_source.is_some() && source.image.is_none())
                || source_url(&source.url).is_none()
                || source.title.len() > 1024
                || source
                    .published_at
                    .as_ref()
                    .is_some_and(|date| date.len() > 128)
                || bytes > MAX_TEXT
                || (source.truncated && !self.truncated)
            {
                return Err(RetrievalError::Protocol);
            }
        }
        Ok(())
    }
}
/// Syntactic link validation only. The network owner additionally checks DNS.
pub fn source_url(value: &str) -> Option<url::Url> {
    if value.len() > MAX_URL {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn durable_source_boundaries_are_not_html_or_javascript_links() {
        assert!(source_url("javascript:alert(1)").is_none());
        assert!(source_url("https://user:pass@example.com").is_none());
        assert!(source_url("https://example.com/a#b").is_some());
        assert!(
            serde_json::from_str::<RetrievalConfig>(
                r#"{"web_fetch":"local","web_search":"disabled","proxy":"x"}"#
            )
            .is_err()
        );
        assert_eq!(
            RetrievalConfig::default().snapshot().identity().id(),
            CONFIG_DOMAIN
        );
    }
}

/// Exact saved retrieval configuration codec.
pub const CONFIG_CODEC_VERSION: u32 = 2;

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_retrieval,
    RetrievalConfig,
    CONFIG_CODEC_VERSION,
    format!(
        "tests/fixtures/persistence/retrieval-v{}.json",
        CONFIG_CODEC_VERSION
    ),
    {
        let mut samples = Vec::new();
        for web_fetch in [
            FetchProvider::Disabled,
            FetchProvider::Local,
            FetchProvider::DeepSeek,
        ] {
            for web_search in [
                SearchProvider::Disabled,
                SearchProvider::Exa,
                SearchProvider::DeepSeek,
            ] {
                samples.push(RetrievalConfig {
                    web_fetch,
                    web_search,
                });
            }
        }
        samples
    },
    |path: &std::path::Path, version: u32| {
        assert_eq!(version, 1);
        let bytes = std::fs::read(path).unwrap();
        let fixture: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for saved in fixture["payload"]["samples"].as_array().unwrap() {
            assert!(serde_json::from_str::<RetrievalConfig>(saved.as_str().unwrap()).is_err());
        }
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
);
