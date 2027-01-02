#![cfg(unix)]

#[path = "support/product.rs"]
mod product;
use rsi::{DEFAULT_AGENT_PRESET_ID, StandardComposition};
use rsi_agent_composition_protocol::{AgentCompositionContract, AgentGenerationSeed};
use rsi_agent_session_protocol::AgentPresetId;
use rsi_host::{HostPaths, Profile};
use rsi_retrieval::{RetrievalContract, RetrievalError};
use rsi_settings_protocol::SettingsContract;
use rsi_tools_protocol::{ToolCall, ToolExecutionPolicy, ToolStart};
use serde_json::json;
use std::{collections::BTreeMap, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;
fn composition(root: &Path) -> StandardComposition {
    StandardComposition::new(
        HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap(),
        BTreeMap::new(),
        None,
        rsi::ApplicationCatalogMetadata::default(),
    )
}
async fn call(
    pin: &rsi_agent_composition_protocol::AgentCompositionPin,
    host: &rsi_host::RunningHost,
    root: &Path,
    id: &str,
    name: &str,
    arguments: serde_json::Value,
) -> Arc<rsi_tools_protocol::ToolResult> {
    call_with_extensions(pin, host, root, id, name, arguments, Default::default()).await
}

async fn call_with_extensions(
    pin: &rsi_agent_composition_protocol::AgentCompositionPin,
    host: &rsi_host::RunningHost,
    root: &Path,
    id: &str,
    name: &str,
    arguments: serde_json::Value,
    extensions: rsi_tools_protocol::ToolExecutionExtensions,
) -> Arc<rsi_tools_protocol::ToolResult> {
    pin.tools()
        .prepare(
            rsi_tools_protocol::ToolInvocation::new(
                id,
                ToolCall {
                    id: id.into(),
                    name: name.into(),
                    arguments: arguments.try_into().unwrap(),
                },
            )
            .unwrap(),
        )
        .unwrap()
        .start(ToolStart {
            cancellation: CancellationToken::new(),
            policy: ToolExecutionPolicy {
                mode: rsi_sandbox::SandboxMode::ReadOnly,
                cwd: root.into(),
                workspace: root.into(),
            },
            sandbox: host.lookup_local::<rsi_sandbox::SandboxContract>().unwrap(),
            job_scope: None,
            extensions,
        })
        .await
        .unwrap()
}
#[tokio::test]
async fn real_catalog_defaults_off_freezes_providers_restores_offline_and_current_disable_returns_tool_error()
 {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let host = composition(&root)
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&host).await;
    let resolver = host.lookup_local::<AgentCompositionContract>().unwrap();
    let preset = AgentPresetId::new(DEFAULT_AGENT_PRESET_ID).unwrap();
    let disabled = resolver.pin(&preset, None).await.unwrap();
    assert!(
        !disabled
            .tools()
            .definitions()
            .iter()
            .any(|tool| matches!(tool.name(), "web_fetch" | "web_search"))
    );
    let scope = host
        .lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.retrieval")
        .unwrap();
    let saved = scope
        .replace(0, json!({"web_fetch":"local","web_search":"exa"}))
        .await
        .unwrap();
    let enabled = resolver.pin(&preset, None).await.unwrap();
    assert_ne!(disabled.source_digest(), enabled.source_digest());
    for name in ["web_fetch", "web_search"] {
        assert!(
            enabled
                .tools()
                .definitions()
                .iter()
                .any(|tool| tool.name() == name)
        );
    }
    let blocked = call(
        &enabled,
        &host,
        &root,
        "private",
        "web_fetch",
        json!({"url":"http://127.0.0.1/"}),
    )
    .await;
    assert!(blocked.is_error);
    assert_eq!(blocked.value["error"], "blocked_url");
    let missing = call(
        &enabled,
        &host,
        &root,
        "missing",
        "web_search",
        json!({"query":"fixture query"}),
    )
    .await;
    assert!(missing.is_error);
    assert_eq!(missing.value["error"], "missing_credential");
    let seed = AgentGenerationSeed::new(enabled.domains().baseline().to_vec()).unwrap();
    let definitions = enabled.tools().definitions();
    scope
        .replace(
            saved.version().revision,
            json!({"web_fetch":"disabled","web_search":"disabled"}),
        )
        .await
        .unwrap();
    let result = call(
        &enabled,
        &host,
        &root,
        "disabled",
        "web_fetch",
        json!({"url":"https://example.com"}),
    )
    .await;
    assert!(result.is_error);
    assert_eq!(result.value["error"], "disabled");
    drop((enabled, disabled, resolver, scope));
    assert!(host.shutdown().await.is_clean());
    let reopened = composition(&root)
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&reopened).await;
    let resolver = reopened.lookup_local::<AgentCompositionContract>().unwrap();
    let restored = resolver.pin(&preset, Some(&seed)).await.unwrap();
    assert_eq!(restored.tools().definitions(), definitions);
    assert_eq!(restored.domains().baseline(), seed.states());
    drop((restored, resolver));
    assert!(reopened.shutdown().await.is_clean());
}
#[tokio::test]
async fn provider_replacement_cannot_retarget_sealed_calls_or_authorize_another_operation() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let host = composition(&root)
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&host).await;
    let resolver = host.lookup_local::<AgentCompositionContract>().unwrap();
    let preset = AgentPresetId::new(DEFAULT_AGENT_PRESET_ID).unwrap();
    let scope = host
        .lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.retrieval")
        .unwrap();
    let before = scope
        .replace(0, json!({"web_search":"exa","web_fetch":"local"}))
        .await
        .unwrap();
    let old = resolver.pin(&preset, None).await.unwrap();
    let changed = scope
        .replace(
            before.revision,
            json!({"web_search":"deepseek-search-api","web_fetch":"local"}),
        )
        .await
        .unwrap();
    let changed_search = call(
        &old,
        &host,
        &root,
        "old-search",
        "web_search",
        json!({"query":"fixture"}),
    )
    .await;
    assert_eq!(changed_search.value["error"], "provider_changed");
    let local = call(
        &old,
        &host,
        &root,
        "old-local",
        "web_fetch",
        json!({"url":"http://localhost/"}),
    )
    .await;
    assert_eq!(local.value["error"], "blocked_url");
    scope
        .replace(
            changed.revision,
            json!({"web_search":"deepseek-search-api","web_fetch":"deepseek-fetch-api"}),
        )
        .await
        .unwrap();
    let changed_fetch = call(
        &old,
        &host,
        &root,
        "old-url",
        "web_fetch",
        json!({"url":"https://example.org/"}),
    )
    .await;
    assert_eq!(changed_fetch.value["error"], "provider_changed");
    let current = resolver.pin(&preset, None).await.unwrap();
    assert_ne!(old.source_digest(), current.source_digest());
    let definitions = current.tools().definitions();
    for (name, arguments) in [
        ("web_search", json!({"query":"fixture"})),
        ("web_fetch", json!({"url":"https://example.org/"})),
    ] {
        let tool = definitions.iter().find(|tool| tool.name() == name).unwrap();
        assert!(tool.description().contains("paid DeepSeek"));
        let missing = call(&current, &host, &root, name, name, arguments).await;
        assert_eq!(missing.value["error"], "missing_credential");
    }
    let blocked = call(
        &current,
        &host,
        &root,
        "private-link",
        "web_fetch",
        json!({"url":"http://127.0.0.1/"}),
    )
    .await;
    assert_eq!(blocked.value["error"], "blocked_url");
    drop((old, current, scope, resolver));
    assert!(host.shutdown().await.is_clean());
}

#[tokio::test]
async fn prior_retrieval_codec_is_refused_before_activation_without_changing_the_seed() {
    use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
    use rsi_retrieval::{CONFIG_CODEC_VERSION, CONFIG_DOMAIN};
    let temporary = tempfile::tempdir().unwrap();
    let host = composition(temporary.path())
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&host).await;
    let resolver = host.lookup_local::<AgentCompositionContract>().unwrap();
    let preset = AgentPresetId::new(DEFAULT_AGENT_PRESET_ID).unwrap();
    let active = resolver.pin(&preset, None).await.unwrap();
    let stored = DomainIdentity::new(CONFIG_DOMAIN, 1).unwrap();
    let states = active
        .domains()
        .baseline()
        .iter()
        .map(|state| {
            if state.identity().id() == CONFIG_DOMAIN {
                DomainSnapshot::new(
                    stored.clone(),
                    DomainStateValue::new(json!({"web_fetch":true,"web_search":true})).unwrap(),
                )
            } else {
                state.clone()
            }
        })
        .collect();
    let old = AgentGenerationSeed::new(states).unwrap();
    let bytes = serde_json::to_vec(old.states()).unwrap();
    let error = resolver.pin(&preset, Some(&old)).await.unwrap_err();
    assert_eq!(
        error,
        rsi_agent_composition_protocol::AgentCompositionError::UnsupportedSeedCodec {
            stored,
            expected: DomainIdentity::new(CONFIG_DOMAIN, CONFIG_CODEC_VERSION).unwrap(),
        }
    );
    assert!(error.to_string().contains("start a new conversation"));
    assert_eq!(serde_json::to_vec(old.states()).unwrap(), bytes);
    assert!(
        resolver
            .pin(&preset, None)
            .await
            .unwrap()
            .same_generation(&active)
    );
    drop((active, resolver));
    assert!(host.shutdown().await.is_clean());
}

#[tokio::test]
#[ignore = "explicit RSI_LIVE_RETRIEVAL=1 permits public external HTTP/S requests"]
async fn live_public_retrieval_uses_actual_checked_dns_pinning_and_html_extraction() {
    assert_eq!(std::env::var("RSI_LIVE_RETRIEVAL").as_deref(), Ok("1"));
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let host = composition(&root)
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    host.lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.retrieval")
        .unwrap()
        .replace(0, json!({"web_fetch":"local","web_search":"disabled"}))
        .await
        .unwrap();
    let service = host.lookup_local::<RetrievalContract>().unwrap();
    assert_eq!(
        service
            .fetch(
                rsi_retrieval::FetchProvider::Local,
                "http://127.0.0.1/".into(),
                CancellationToken::new()
            )
            .await,
        Err(RetrievalError::BlockedUrl)
    );
    let result = service
        .fetch(
            rsi_retrieval::FetchProvider::Local,
            "https://www.iana.org/help/example-domains".into(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    result.validate().unwrap();
    assert_eq!(result.sources[0].title, "Example Domains");
    assert!(result.sources[0].text.contains("RFC 2606"));
    if let Ok(path) = std::env::var("RSI_LIVE_RETRIEVAL_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
    }
    drop(service);
    assert!(host.shutdown().await.is_clean());
}

#[tokio::test]
#[ignore = "explicit opt-in to paid DeepSeek Web API requests with an isolated retrieval credential"]
async fn live_deepseek_retrieval() {
    use rsi_credentials_protocol::{CredentialsAdminContract, SecretValue};
    use rsi_retrieval::{RetrievalCredential, RetrievalResult};
    use serde::Deserialize;
    assert_eq!(
        std::env::var("RSI_LIVE_RETRIEVAL_DEEPSEEK").as_deref(),
        Ok("1")
    );
    let secret = std::env::var("RSI_RETRIEVAL_DEEPSEEK_API_KEY")
        .ok()
        .and_then(|key| SecretValue::new(key).ok())
        .expect("supply a separate, nonempty RSI_RETRIEVAL_DEEPSEEK_API_KEY");
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let host = composition(&root)
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&host).await;
    host.lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.retrieval")
        .unwrap()
        .replace(
            0,
            json!({
                "web_fetch":"deepseek-fetch-api","web_search":"deepseek-search-api"
            }),
        )
        .await
        .unwrap();
    let preset = AgentPresetId::new(DEFAULT_AGENT_PRESET_ID).unwrap();
    let pin = host
        .lookup_local::<AgentCompositionContract>()
        .unwrap()
        .pin(&preset, None)
        .await
        .unwrap();
    let admin = host.lookup_local::<CredentialsAdminContract>().unwrap();
    let reference = RetrievalCredential::DeepSeek.reference();
    admin.set(&reference, secret).await.unwrap();
    let mut report = serde_json::Map::new();
    let mut extensions = rsi_tools_protocol::ToolExecutionExtensions::default();
    let queries = match std::env::var("RSI_LIVE_RETRIEVAL_IMAGES").as_deref() {
        Ok("reverse") => {
            use base64::Engine;
            // Synthetic red square. Never upload an operator file for this check.
            let png=base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAMAAAADACAMAAABlApw1AAAABlBMVEXu+//xMiQNvQ3HAAAAg0lEQVR42u3PAQ0AAAgDoNu/tDF0HzQgAQAAAAAAAArNDQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAYFvAQAAAAAAAOixCt83Ul4w6OIAAAAASUVORK5CYII=").unwrap();
            let media = host
                .lookup_local::<rsi_media_protocol::MediaContract>()
                .unwrap();
            let image = media.import_image(png.into()).await.unwrap().descriptor();
            let source = format!("sha256:{}", image.sha256());
            extensions = extensions
                .with(Arc::new(rsi_tools_protocol::PreparedStepMedia::new(
                    media,
                    vec![image],
                )))
                .unwrap();
            vec![(
                "reverse_search",
                "web_search",
                json!({"type":"image","max_results":1,"image":{"source":source,"region":{"x_min":0.05,"x_max":0.95,"y_min":0.05,"y_max":0.95}}}),
            )]
        }
        Ok("1") => vec![(
            "image_search",
            "web_search",
            json!({"query":"red kite flying","type":"image","max_results":1}),
        )],
        _ => vec![
            (
                "web_search",
                "web_search",
                json!({"query":"IANA example domains","max_results":1}),
            ),
            (
                "web_fetch",
                "web_fetch",
                json!({"url":"https://example.com/"}),
            ),
        ],
    };
    for (id, tool, args) in queries {
        let images = args["type"] == "image";
        let result =
            call_with_extensions(&pin, &host, &root, id, tool, args, extensions.clone()).await;
        let outcome = if result.is_error {
            let error = RetrievalError::deserialize(&result.value["error"]).unwrap();
            json!({"ok":false,"error":error})
        } else {
            let result = RetrievalResult::deserialize(&result.value).unwrap();
            result.validate().unwrap();
            let count = result.sources.len();
            let useful = result.sources.iter().any(|source| {
                if images {
                    source.image.is_some()
                } else {
                    !source.text.trim().is_empty()
                }
            });
            json!({"ok":useful,"sources":count,"truncated":result.truncated})
        };
        report.insert(id.into(), outcome);
    }
    assert!(admin.unset(&reference).await.unwrap());
    drop((pin, admin));
    assert!(host.shutdown().await.is_clean());
    if let Ok(path) = std::env::var("RSI_LIVE_RETRIEVAL_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
    assert!(
        report.values().all(|outcome| outcome["ok"] == true),
        "{report:?}"
    );
}
