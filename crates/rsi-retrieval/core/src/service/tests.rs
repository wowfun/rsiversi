use super::*;
#[derive(Debug)]
struct SettingsFixture(Option<Value>);
#[async_trait::async_trait]
impl SettingsScope for SettingsFixture {
    fn watch_flag(
        &self,
        _: &'static str,
    ) -> rsi_settings_protocol::Result<tokio::sync::watch::Receiver<bool>> {
        unreachable!("retrieval reads settings when admitting a request")
    }

    async fn wait_for_change(
        &self,
        _: Option<u64>,
    ) -> rsi_settings_protocol::Result<rsi_settings_protocol::SettingsSnapshot> {
        unreachable!("retrieval reads settings when admitting a request")
    }
    async fn user_value(
        &self,
        _: Option<&str>,
    ) -> rsi_settings_protocol::Result<(rsi_settings_protocol::SettingsVersion, Option<Value>)>
    {
        unreachable!("retrieval reads resolved settings")
    }
    fn get(&self) -> rsi_settings_protocol::Result<rsi_settings_protocol::SettingsSnapshot> {
        Ok(rsi_settings_protocol::SettingsSnapshot {
            scope_id: rsi_settings_protocol::SettingsScopeId::parse("a".repeat(32)).unwrap(),
            revision: 0,
            value: self
                .0
                .clone()
                .ok_or_else(|| rsi_settings_protocol::SettingsError::Corrupt("fixture".into()))?
                .try_into()?,
        })
    }
    async fn replace(
        &self,
        _: u64,
        _: Value,
    ) -> rsi_settings_protocol::Result<rsi_settings_protocol::SettingsSnapshot> {
        unreachable!()
    }
    async fn clear(
        &self,
        _: u64,
    ) -> rsi_settings_protocol::Result<rsi_settings_protocol::SettingsSnapshot> {
        unreachable!()
    }
}
#[async_trait::async_trait]
impl CredentialsResolve for SettingsFixture {
    async fn resolve(
        &self,
        _: &rsi_credentials_protocol::CredentialRef,
    ) -> rsi_credentials_protocol::Result<rsi_credentials_protocol::ResolvedCredential> {
        panic!("invalid or disabled settings must not resolve credentials")
    }
}
#[tokio::test]
async fn corrupt_or_unreadable_configuration_is_distinct_from_disabled_access() {
    for (value, expected) in [
        (None, RetrievalError::Configuration),
        (
            Some(json!({"web_fetch":false,"web_search":false})),
            RetrievalError::Configuration,
        ),
        (
            Some(json!({"web_fetch":"deepseek-fetch-api","web_search":"disabled"})),
            RetrievalError::ProviderChanged,
        ),
        (
            Some(json!({"web_fetch":"invalid"})),
            RetrievalError::Configuration,
        ),
        (
            Some(json!({"web_fetch":"disabled","web_search":"disabled"})),
            RetrievalError::Disabled,
        ),
    ] {
        let fixture = Arc::new(SettingsFixture(value));
        let service = Arc::new(RetrievalService {
            dns: Arc::new(crate::PublicDestinationResolver::new()),
            settings: fixture.clone(),
            credentials: fixture,
            permits: Arc::new(Semaphore::new(1)),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });
        assert_eq!(
            service
                .fetch(
                    FetchProvider::Local,
                    "https://example.com/".into(),
                    CancellationToken::new()
                )
                .await,
            Err(expected)
        );
        assert!(
            service.dns.dns.get().is_none(),
            "rejected access never initializes DNS"
        );
        service.shutdown().await;
    }
}
#[tokio::test]
async fn worker_panics_are_not_content_decode_or_cancellation_errors() {
    let new_work = || Work {
        dns: Arc::new(crate::PublicDestinationResolver::new()),
        stop: CancellationToken::new(),
        tasks: TaskTracker::new(),
        permit: Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap(),
    };
    assert_eq!(
        new_work()
            .blocking::<()>(|_| panic!("injected worker failure"))
            .await,
        Err(RetrievalError::WorkerFailed)
    );
    let work = new_work();
    work.stop.cancel();
    assert_eq!(
        work.blocking(|_| Ok(())).await,
        Err(RetrievalError::Cancelled)
    );
}
#[test]
fn exa_request_and_sources_preserve_real_highlights_without_generated_answers() {
    let (key, endpoint, body) = Api::Search(RetrievalCredential::Exa, 5).prepare("rust ownership");
    assert_eq!(key, RetrievalCredential::Exa);
    assert_eq!(endpoint, "https://api.exa.ai/search");
    let request: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        request,
        json!({"query":"rust ownership","type":"auto","numResults":5,"contents":{"highlights":{"highlightsPerUrl":1}}})
    );
    let response = json!({"results":[{"url":"https://example.com/a","title":"Source A","highlights":[" ","Exact provider highlight","ignored"],"publishedDate":"2026-09-16"},{"url":"https://example.com/b","highlights":[]},{"url":"https://example.com/c"}]});
    let result = text_search(
        RetrievalCredential::Exa,
        "rust ownership".into(),
        5,
        &response.to_string(),
    )
    .unwrap();
    result.validate().unwrap();
    assert_eq!(result.sources.len(), 1);
    assert_eq!(result.omitted, 2);
    assert!(!result.truncated);
    assert_eq!(result.sources[0].text, "Exact provider highlight");
    assert_eq!(
        result.sources[0].published_at.as_deref(),
        Some("2026-09-16")
    );
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains("generated")
    );
    let mut entries = vec![
        json!({"url":"https://example.com/a","highlights":["界".repeat(9000)],"title":"x".repeat(2000)}),
    ];
    entries.extend((0..10).map(|_| json!({"url":"https://example.com/b","highlights":["useful"]})));
    let result = text_search(
        RetrievalCredential::Exa,
        "query".into(),
        5,
        &json!({"results":entries}).to_string(),
    )
    .unwrap();
    result.validate().unwrap();
    assert_eq!(result.sources.len(), 5);
    assert!(result.truncated);
    assert!(result.sources[0].truncated);
    assert_eq!(result.sources[0].title.len(), 1024);
    assert!(result.sources[0].text.len() <= 8192);
    for response in [
        json!({}),
        json!({"results":[{"url":"https://example.com","highlights":[42]}]}),
    ] {
        assert_eq!(
            text_search(
                RetrievalCredential::Exa,
                "x".into(),
                5,
                &response.to_string()
            ),
            Err(RetrievalError::Protocol)
        );
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_blocking_work_retains_admission_and_owner_shutdown_until_actual_completion() {
    let permits = Arc::new(Semaphore::new(1));
    let tasks = TaskTracker::new();
    let work = Work {
        dns: Arc::new(crate::PublicDestinationResolver::new()),
        stop: CancellationToken::new(),
        tasks: tasks.clone(),
        permit: permits.clone().try_acquire_owned().unwrap(),
    };
    let (started, started_wait) = tokio::sync::oneshot::channel();
    let (release, release_wait) = std::sync::mpsc::channel();
    let stop = work.stop.clone();
    let waiter = tokio::spawn(async move {
        work.blocking(move |_| {
            let _ = started.send(());
            release_wait.recv().unwrap();
            Ok(())
        })
        .await
    });
    started_wait.await.unwrap();
    stop.cancel();
    waiter.abort();
    let _ = waiter.await;

    assert!(permits.clone().try_acquire_owned().is_err());
    tasks.close();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), tasks.wait())
            .await
            .is_err()
    );
    release.send(()).unwrap();
    tasks.wait().await;
    assert!(permits.try_acquire_owned().is_ok());
}

#[test]
fn unusable_search_urls_do_not_hide_other_provider_sources() {
    let response = json!({"results":[
        {"url":"https://example.com/a", "highlights":["valid first"]},
        {"url":"javascript:alert(1)", "highlights":["invalid"]},
        {"highlights":["no URL"]},
        {"url":"https://example.com/b", "highlights":["valid last"]}
    ]});
    let result = text_search(
        RetrievalCredential::Exa,
        "fixture".into(),
        10,
        &response.to_string(),
    )
    .unwrap();
    assert_eq!(
        result
            .sources
            .iter()
            .map(|source| source.text.as_str())
            .collect::<Vec<_>>(),
        ["valid first", "valid last"]
    );
    assert_eq!(result.omitted, 2);
    result.validate().unwrap();
}

#[tokio::test]
#[cfg_attr(windows, ignore = "opens a loopback UDP DNS server")]
async fn dns_deadlines_release_all_operation_slots_and_do_not_hold_shutdown() {
    use hickory_resolver::{
        TokioResolver,
        config::{LookupIpStrategy, NameServerConfig, ResolverConfig},
        net::runtime::TokioRuntimeProvider,
    };
    let sink = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut nameserver = NameServerConfig::udp_and_tcp("127.0.0.1".parse().unwrap());
    nameserver.trust_negative_responses = false;
    for connection in &mut nameserver.connections {
        connection.port = sink.local_addr().unwrap().port();
    }
    let config = ResolverConfig::from_name_servers(vec![nameserver]);
    let mut builder = TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
    builder.options_mut().ip_strategy = LookupIpStrategy::Ipv4AndIpv6;
    builder.options_mut().timeout = std::time::Duration::from_mins(1);
    builder.options_mut().attempts = 1;
    let fixture = Arc::new(SettingsFixture(Some(
        json!({"web_fetch":"local","web_search":"disabled"}),
    )));
    let service = Arc::new(RetrievalService {
        dns: Arc::new(crate::PublicDestinationResolver {
            dns: tokio::sync::OnceCell::new_with(Some(builder.build().unwrap())),
        }),
        settings: fixture.clone(),
        credentials: fixture,
        permits: Arc::new(Semaphore::new(8)),
        stop: CancellationToken::new(),
        tasks: TaskTracker::new(),
    });
    let mut requests = vec![];
    for index in 0..8 {
        let service = service.clone();
        requests.push(tokio::spawn(async move {
            service
                .fetch(
                    FetchProvider::Local,
                    format!("https://pending-{index}.example/"),
                    CancellationToken::new(),
                )
                .await
        }));
    }
    let mut packet = [0; 4096];
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        sink.recv_from(&mut packet),
    )
    .await
    .unwrap()
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while service.permits.available_permits() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::pause();
    assert_eq!(service.permits.available_permits(), 0);
    assert_eq!(
        service
            .fetch(
                FetchProvider::Local,
                "https://busy.example/".into(),
                CancellationToken::new()
            )
            .await,
        Err(RetrievalError::Busy)
    );
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    for request in requests {
        assert_eq!(request.await.unwrap(), Err(RetrievalError::Timeout));
    }
    assert_eq!(
        service.permits.available_permits(),
        8,
        "DNS futures must not retain Work after the deadline"
    );
    tokio::time::timeout(std::time::Duration::from_secs(1), service.shutdown())
        .await
        .unwrap();
    assert!(service.tasks.is_empty());
}

#[test]
fn deepseek_search_sends_only_the_tool_query_and_normalizes_attributed_results() {
    let api = Api::Search(RetrievalCredential::DeepSeek, 3);
    let (key, endpoint, body) = api.prepare("garden notes");
    assert_eq!(key.reference().owner().as_str(), crate::SETTINGS_NAMESPACE);
    assert_eq!(key.reference().slot(), "deepseek");
    assert_eq!(endpoint, "https://api.deepseek.com/v1/tools/search");
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"query":"garden notes","count":3,"need_content":false})
    );
    let results = json!({"results":[
        {"url":"https://example.org/first","snippet":"brief","summary":"longer","title":"Seedlings","date":"2026-07-01"},
        {"url":"https://example.org/second","snippet":"useful","summary":" ","title":"Notes","date":null},
        {"url":"javascript:alert(1)","snippet":"unsafe","title":"","date":null},
        {"url":"https://example.org/empty","snippet":"","title":"","date":null},
        {"url":"https://example.org/third","snippet":"x".repeat(8200),"title":"","date":null},
        {"url":"https://example.org/fourth","snippet":"excess","title":"","date":null}
    ]});
    let result = api
        .normalize("garden notes".into(), &results.to_string())
        .unwrap();
    result.validate().unwrap();
    assert_eq!(result.omitted, 2);
    assert_eq!(result.sources.len(), 3);
    assert_eq!(result.sources[0].title, "Seedlings");
    assert_eq!(result.sources[0].text, "longer");
    assert_eq!(
        result.sources[0].published_at.as_deref(),
        Some("2026-07-01")
    );
    assert_eq!(result.sources[1].text, "useful");
    assert_eq!(result.sources[1].published_at, None);
    assert_eq!(result.sources[2].text.len(), 8192);
    assert!(result.truncated && result.sources[2].truncated);
}

#[test]
fn deepseek_fetch_strips_fragments_and_preserves_markdown_with_utf8_truncation() {
    let requested = "https://public.example/page?lang=en#local";
    let api = Api::DeepSeekFetch(network::parse_url(requested).unwrap());
    let (key, endpoint, body) = api.prepare(requested);
    assert_eq!(key, RetrievalCredential::DeepSeek);
    assert_eq!(endpoint, "https://api.deepseek.com/v1/tools/fetch");
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"url":"https://public.example/page?lang=en"})
    );
    let response = json!({"content":format!("# Garden\n\n{}", "界".repeat(MAX_TEXT/3))});
    let result = api
        .normalize(requested.into(), &response.to_string())
        .unwrap();
    result.validate().unwrap();
    assert_eq!(result.request, requested);
    assert_eq!(result.sources[0].url, "https://public.example/page?lang=en");
    assert!(result.sources[0].text.starts_with("# Garden\n\n界"));
    assert!((MAX_TEXT - 2..=MAX_TEXT).contains(&result.sources[0].text.len()));
    assert!(result.truncated && result.sources[0].truncated);
}

#[test]
fn malformed_provider_payloads_are_rejected_without_returning_raw_data() {
    for invalid in [
        json!({}),
        json!({"content":"   "}),
        json!({"content":false}),
    ] {
        let url = "https://example.org";
        let api = Api::DeepSeekFetch(network::parse_url(url).unwrap());
        assert_eq!(
            api.normalize(url.into(), &invalid.to_string()),
            Err(RetrievalError::Protocol)
        );
    }
    for invalid in [
        json!({"results":false}),
        json!({"results":[{"url":"https://example.org","title":"A","snippet":3,"date":null}]}),
        json!({"results":[{"url":"https://example.org","title":"A","snippet":"X","date":true}]}),
        json!({"results":[{"url":"https://example.org","title":"A","snippet":"X","date":null,"summary":false}]}),
    ] {
        let api = Api::Search(RetrievalCredential::DeepSeek, 10);
        assert_eq!(
            api.normalize("test".into(), &invalid.to_string()),
            Err(RetrievalError::Protocol)
        );
    }
}

#[tokio::test]
async fn provider_replacement_and_invalid_urls_cannot_trigger_network_or_key_resolution() {
    let fixture = Arc::new(SettingsFixture(Some(json!({
        "web_fetch":"deepseek-fetch-api","web_search":"deepseek-search-api",
    }))));
    let service = Arc::new(RetrievalService {
        dns: Arc::new(crate::PublicDestinationResolver::new()),
        settings: fixture.clone(),
        credentials: fixture,
        permits: Arc::new(Semaphore::new(1)),
        stop: CancellationToken::new(),
        tasks: TaskTracker::new(),
    });
    let stop = CancellationToken::new();
    for args in [
        json!({"image":{"source":"sha256:missing"}}),
        json!({"type":"image","query":"find kites"}),
    ] {
        assert_eq!(
            service
                .search_input(SearchProvider::Exa, &args, None, stop.clone())
                .await,
            Err(RetrievalError::UnsupportedImageSearch)
        );
    }
    for args in [
        json!({"type":"image"}),
        json!({"image":{"source":"https://site.test","region":{"x_max":0}}}),
        json!({"type":"web","image":{"source":"https://site.test"}}),
    ] {
        assert_eq!(
            service
                .search_input(SearchProvider::DeepSeek, &args, None, stop.clone())
                .await,
            Err(RetrievalError::InvalidInput)
        );
    }
    for url in [
        "http://localhost/",
        "http://10.10.0.1/",
        "http://[::1]/",
        "http://user:secret@example.org/",
        "https://example.org:9000/",
    ] {
        assert_eq!(
            service
                .fetch(FetchProvider::DeepSeek, url.into(), stop.clone())
                .await,
            Err(RetrievalError::BlockedUrl)
        );
    }
    assert_eq!(
        service
            .search(SearchProvider::Exa, "test".into(), None, stop.clone())
            .await,
        Err(RetrievalError::ProviderChanged)
    );
    assert_eq!(
        service
            .search(
                SearchProvider::DeepSeek,
                "test".into(),
                Some(11),
                stop.clone()
            )
            .await,
        Err(RetrievalError::InvalidInput)
    );
    stop.cancel();
    assert_eq!(
        service
            .fetch(FetchProvider::DeepSeek, "https://example.org/".into(), stop)
            .await,
        Err(RetrievalError::Cancelled)
    );
    assert!(service.dns.dns.get().is_none());
    service.shutdown().await;
}

fn text_search(
    provider: RetrievalCredential,
    request: String,
    maximum: u8,
    text: &str,
) -> Result<RetrievalResult> {
    normalize_search(provider, request, maximum, text, false, None)
}

#[tokio::test]
async fn image_requests_stream_the_original_png_and_release_the_shared_allowance() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use futures_util::StreamExt;
    let a = RETRIEVAL_IMAGE_BYTES
        .try_acquire_many(32 * 1024 * 1024)
        .unwrap();
    let b = RETRIEVAL_IMAGE_BYTES
        .try_acquire_many(32 * 1024 * 1024)
        .unwrap();
    assert!(RETRIEVAL_IMAGE_BYTES.try_acquire().is_err());
    drop(b);
    let data = vec![171u8; 98_305];
    let prefix =
        br#"{"type":"image_to_image","image":{"region":{"x_min":0.25},"base64":""#.to_vec();
    let chunks = image_stream(prefix, data.clone(), a)
        .collect::<Vec<_>>()
        .await;
    let encoded = chunks
        .into_iter()
        .collect::<std::io::Result<Vec<_>>>()
        .unwrap();
    assert!(encoded.iter().all(|chunk| chunk.len() <= 64 * 1024));
    let body: Value = serde_json::from_slice(&encoded.concat()).unwrap();
    assert_eq!(body["image"]["region"]["x_min"], 0.25);
    assert_eq!(
        STANDARD
            .decode(body["image"]["base64"].as_str().unwrap())
            .unwrap(),
        data
    );
    assert_eq!(RETRIEVAL_IMAGE_BYTES.available_permits(), 64 * 1024 * 1024);
}

#[test]
fn offline_image_results_are_bound_to_the_original_source_and_exclude_unsafe_links() {
    let source = format!("sha256:{}", "a".repeat(64));
    let v=normalize_search(RetrievalCredential::DeepSeek,String::new(),10,r#"{"results":[
      {"url":"https://site.test/a","title":"kites","date":null,"snippet":"","image":{"url":"https://images.test/a","thumbnail_url":"javascript:alert(0)","originurl":"https://site.test/original","image_alt":"a kite"}},
      {"url":"https://site.test/b","title":"b","date":null,"snippet":"b","image":{"url":"data:text/plain,unsafe"}}
    ]}"#,true,Some(source.clone())).unwrap();
    v.validate().unwrap();
    assert_eq!(v.version, 2);
    assert_eq!(v.image_source.as_deref(), Some(source.as_str()));
    assert_eq!(v.omitted, 1);
    assert_eq!(v.sources.len(), 1);
    let image = v.sources[0].image.as_ref().unwrap();
    assert!(image.thumbnail_url.is_none());
    assert_eq!(image.alt.as_deref(), Some("a kite"));
    assert!(!serde_json::to_string(&v).unwrap().contains("base64"));
}
