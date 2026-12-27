use crate::{
    FetchProvider, MAX_TEXT, RetrievalConfig, RetrievalCredential, RetrievalError,
    RetrievalOperation, RetrievalResult, RetrievedSource, SearchProvider, decode, network,
    source_url,
};
use rsi_credentials_protocol::CredentialsResolve;
use rsi_settings_protocol::SettingsScope;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use url::Url;
type Result<T> = std::result::Result<T, RetrievalError>;

/// Per-operation work whose admission remains held by real blocking work.
#[derive(Debug)]
pub(crate) struct Work {
    pub(crate) dns: Arc<crate::PublicDestinationResolver>,
    stop: CancellationToken,
    tasks: TaskTracker,
    permit: OwnedSemaphorePermit,
}
impl Work {
    async fn blocking<T: Send + 'static>(
        self,
        f: impl FnOnce(CancellationToken) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let Self {
            stop,
            tasks,
            permit,
            ..
        } = self;
        tasks
            .spawn_blocking(move || {
                // An abandoned receiver cannot release admission while decoding continues.
                let _admitted = permit;
                if stop.is_cancelled() {
                    return Err(RetrievalError::Cancelled);
                }
                f(stop)
            })
            .await
            .map_err(|_| RetrievalError::WorkerFailed)?
    }
}

#[derive(Debug)]
enum Request {
    Local(Url),
    Api(Api),
}

#[derive(Debug)]
enum Api {
    Search(RetrievalCredential, u8),
    DeepSeekFetch(Url),
}

/// Settings-aware service. No request is made by configuration or history reads.
#[derive(Debug)]
pub struct RetrievalService {
    pub(crate) dns: Arc<crate::PublicDestinationResolver>,
    pub(crate) settings: Arc<dyn SettingsScope>,
    pub(crate) credentials: Arc<dyn CredentialsResolve>,
    pub(crate) permits: Arc<Semaphore>,
    pub(crate) stop: CancellationToken,
    pub(crate) tasks: TaskTracker,
}
/// Static or registered retrieval provider descriptor returned by the active owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetrievalProviderDescriptor {
    /// Stable provider identifier.
    pub id: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Concise provider behavior summary.
    pub description: &'static str,
    /// Independent Retrieval credential used by this provider, if any.
    pub credential: Option<RetrievalCredential>,
}

impl RetrievalService {
    /// Returns the active Search and Fetch providers without external network I/O.
    #[must_use]
    pub fn providers(
        &self,
    ) -> (
        &'static [RetrievalProviderDescriptor],
        &'static [RetrievalProviderDescriptor],
    ) {
        let search = &[
            RetrievalProviderDescriptor {
                id: "exa",
                title: "Exa Search",
                description: "Searches the public web via the Exa API using an independent Host credential.",
                credential: Some(RetrievalCredential::Exa),
            },
            RetrievalProviderDescriptor {
                id: "deepseek-search-api",
                title: "DeepSeek Search API",
                description: "Sends the Tool query to DeepSeek. Uses the paid API with a separate Retrieval key shared with DeepSeek Fetch.",
                credential: Some(RetrievalCredential::DeepSeek),
            },
        ];
        let fetch = &[
            RetrievalProviderDescriptor {
                id: "local",
                title: "Local HTTP/S Fetch",
                description: "Fetches public HTTP/S pages directly from the Host with private-network filtering.",
                credential: None,
            },
            RetrievalProviderDescriptor {
                id: "deepseek-fetch-api",
                title: "DeepSeek Fetch API",
                description: "Sends the public URL including its query to DeepSeek. Uses the paid API with a separate Retrieval key shared with DeepSeek Search.",
                credential: Some(RetrievalCredential::DeepSeek),
            },
        ];
        (search, fetch)
    }

    /// Synchronous provider choices for pre-seal composition capture and current authorization.
    ///
    /// # Errors
    /// Returns a closed failure when current Settings cannot be decoded.
    pub fn config(&self) -> Result<RetrievalConfig> {
        let snapshot = self
            .settings
            .get()
            .map_err(|_| RetrievalError::Configuration)?;
        serde::Deserialize::deserialize(&*snapshot.value).map_err(|_| RetrievalError::Configuration)
    }
    /// Fetches one public page with the provider authorized by both the Session and Settings.
    ///
    /// # Errors
    /// Rejects changed or disabled providers, private destinations and bounded transport failures.
    pub async fn fetch(
        self: &Arc<Self>,
        provider: FetchProvider,
        url: String,
        cancellation: CancellationToken,
    ) -> Result<RetrievalResult> {
        let target = match self.config()?.web_fetch {
            FetchProvider::Disabled => return Err(RetrievalError::Disabled),
            current if current != provider => return Err(RetrievalError::ProviderChanged),
            FetchProvider::Local => Request::Local(network::parse_url(&url)?),
            FetchProvider::DeepSeek => Request::Api(Api::DeepSeekFetch(network::parse_url(&url)?)),
        };
        self.run(target, url, cancellation).await
    }

    /// Searches with the provider authorized by both the Session and Settings.
    ///
    /// # Errors
    /// Rejects changed or disabled providers, invalid queries and bounded provider failures.
    pub async fn search(
        self: &Arc<Self>,
        provider: SearchProvider,
        query: String,
        maximum: Option<u8>,
        cancellation: CancellationToken,
    ) -> Result<RetrievalResult> {
        let (key, default_count) = match self.config()?.web_search {
            SearchProvider::Disabled => return Err(RetrievalError::Disabled),
            current if current != provider => return Err(RetrievalError::ProviderChanged),
            SearchProvider::Exa => (RetrievalCredential::Exa, 5),
            SearchProvider::DeepSeek => (RetrievalCredential::DeepSeek, 10),
        };
        let count = maximum.unwrap_or(default_count);
        if query.trim().is_empty() || query.len() > 8192 || !(1..=10).contains(&count) {
            return Err(RetrievalError::InvalidInput);
        }
        self.run(Request::Api(Api::Search(key, count)), query, cancellation)
            .await
    }

    async fn run(
        self: &Arc<Self>,
        target: Request,
        request: String,
        cancellation: CancellationToken,
    ) -> Result<RetrievalResult> {
        if cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err(RetrievalError::Cancelled);
        }
        let permit = self
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| RetrievalError::Busy)?;
        let stop = self.stop.child_token();
        let _cancel_on_drop = stop.clone().drop_guard();
        let work = Work {
            dns: self.dns.clone(),
            stop: stop.clone(),
            tasks: self.tasks.clone(),
            permit,
        };
        let active = self.clone();
        self.tasks.spawn(async move {
            tokio::select! {
                biased;
                () = stop.cancelled() => Err(RetrievalError::Cancelled),
                () = cancellation.cancelled() => Err(RetrievalError::Cancelled),
                () = tokio::time::sleep(std::time::Duration::from_secs(30)) => Err(RetrievalError::Timeout),
                result = active.execute(target,request,work) => result,
            }
        }).await.map_err(|_| RetrievalError::WorkerFailed)?
    }

    async fn execute(
        &self,
        target: Request,
        request: String,
        work: Work,
    ) -> Result<RetrievalResult> {
        let api = match target {
            Request::Local(target) => {
                let body = network::fetch(target, &work).await?;
                let url = body.url.to_string();
                let page = work
                    .blocking(move |stop| decode::extract(&body, &stop))
                    .await?;
                return Ok(fetched(request, url, page.title, page.text, page.truncated));
            }
            Request::Api(api) => api,
        };
        let (provider, endpoint, bytes) = api.prepare(&request);
        let key = self
            .credentials
            .resolve(&provider.reference())
            .await
            .map_err(|_| RetrievalError::MissingCredential)?;
        if let Api::DeepSeekFetch(target) = &api {
            // Validate the requested page before sending its URL to the retrieval API.
            work.dns.resolve_url(target).await?;
        }
        let mut header = reqwest::header::HeaderValue::from_str(&format!(
            "Bearer {}",
            key.secret.expose_secret()
        ))
        .map_err(|_| RetrievalError::MissingCredential)?;
        header.set_sensitive(true);
        let body = network::post(endpoint, header, bytes, &work).await?;
        let media = body.media.split(';').next().unwrap_or_default().trim();
        if media != "application/json" && !media.ends_with("+json") {
            return Err(RetrievalError::Protocol);
        }
        work.blocking(move |stop| {
            let text = decode::decode(&body, &stop)?;
            api.normalize(request, &text)
        })
        .await
    }

    /// Stops callers and joins all actual asynchronous and blocking work.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.tasks.close();
        self.tasks.wait().await;
    }
}
fn fetched(
    request: String,
    url: String,
    title: String,
    text: String,
    truncated: bool,
) -> RetrievalResult {
    RetrievalResult {
        version: 1,
        operation: RetrievalOperation::Fetch,
        request,
        omitted: 0,
        truncated,
        sources: vec![RetrievedSource {
            url,
            title,
            text,
            published_at: None,
            truncated,
        }],
    }
}

impl Api {
    fn prepare(&self, query: &str) -> (RetrievalCredential, &'static str, Vec<u8>) {
        let (provider, endpoint, payload) = match self {
            Self::Search(RetrievalCredential::Exa, maximum) => (
                RetrievalCredential::Exa,
                "https://api.exa.ai/search",
                json!({"query":query,"type":"auto","numResults":maximum,"contents":{"highlights":{"highlightsPerUrl":1}}}),
            ),
            Self::Search(RetrievalCredential::DeepSeek, maximum) => (
                RetrievalCredential::DeepSeek,
                "https://api.deepseek.com/v1/tools/search",
                json!({"query":query,"count":maximum,"need_content":false}),
            ),
            Self::DeepSeekFetch(url) => (
                RetrievalCredential::DeepSeek,
                "https://api.deepseek.com/v1/tools/fetch",
                json!({"url":url.as_str()}),
            ),
        };
        (
            provider,
            endpoint,
            serde_json::to_vec(&payload).expect("finite retrieval request"),
        )
    }

    fn normalize(self, request: String, text: &str) -> Result<RetrievalResult> {
        match self {
            Self::Search(provider, maximum) => normalize_search(provider, request, maximum, text),
            Self::DeepSeekFetch(url) => {
                #[derive(serde::Deserialize)]
                struct Page {
                    content: String,
                }
                let Page { mut content } =
                    serde_json::from_str(text).map_err(|_| RetrievalError::Protocol)?;
                if content.trim().is_empty() {
                    return Err(RetrievalError::Protocol);
                }
                let truncated = content.len() > MAX_TEXT;
                if truncated {
                    content.truncate(content.floor_char_boundary(MAX_TEXT));
                    content.shrink_to_fit();
                }
                Ok(fetched(
                    request,
                    url.into(),
                    String::new(),
                    content,
                    truncated,
                ))
            }
        }
    }
}

fn clipped(value: &str, maximum: usize, truncated: &mut bool) -> String {
    let end = value.floor_char_boundary(maximum.min(value.len()));
    *truncated |= end < value.len();
    value[..end].to_owned()
}
fn normalize_search(
    provider: RetrievalCredential,
    request: String,
    maximum: u8,
    text: &str,
) -> Result<RetrievalResult> {
    let value: Value = serde_json::from_str(text).map_err(|_| RetrievalError::Protocol)?;
    let results = value
        .get("results")
        .and_then(Value::as_array)
        .filter(|list| list.len() <= 1024)
        .ok_or(RetrievalError::Protocol)?;
    let mut result = RetrievalResult {
        version: 1,
        operation: RetrievalOperation::Search,
        request,
        sources: vec![],
        omitted: 0,
        truncated: false,
    };
    for entry in results {
        let Some(url) = entry
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| source_url(url).is_some())
        else {
            result.omitted += 1;
            continue;
        };
        let (highlights, date) = match provider {
            RetrievalCredential::Exa => {
                let highlights = match entry.get("highlights") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(list)) if list.iter().all(Value::is_string) => list
                        .iter()
                        .filter_map(Value::as_str)
                        .find(|text| !text.trim().is_empty()),
                    _ => return Err(RetrievalError::Protocol),
                };
                (highlights, "publishedDate")
            }
            RetrievalCredential::DeepSeek => {
                let snippet = entry
                    .get("snippet")
                    .and_then(Value::as_str)
                    .ok_or(RetrievalError::Protocol)?;
                if entry.get("title").and_then(Value::as_str).is_none()
                    || entry.get("date").is_none()
                {
                    return Err(RetrievalError::Protocol);
                }
                let summary = entry
                    .get("summary")
                    .map(|v| v.as_str().ok_or(RetrievalError::Protocol))
                    .transpose()?;
                (
                    summary
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| (!snippet.trim().is_empty()).then_some(snippet)),
                    "date",
                )
            }
        };
        let Some(highlight) = highlights else {
            result.omitted += 1;
            continue;
        };
        if result.sources.len() >= usize::from(maximum) {
            result.truncated = true;
            continue;
        }
        let mut truncated = false;
        let mut field = |name, maximum| -> Result<Option<String>> {
            match entry.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(value)) => Ok(Some(clipped(value, maximum, &mut truncated))),
                _ => Err(RetrievalError::Protocol),
            }
        };
        let title = field("title", 1024)?.unwrap_or_default();
        let published_at = field(date, 128)?.filter(|date| !date.is_empty());
        let text = clipped(highlight, 8 * 1024, &mut truncated);
        result.truncated |= truncated;
        result.sources.push(RetrievedSource {
            url: url.into(),
            title,
            text,
            published_at,
            truncated,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
