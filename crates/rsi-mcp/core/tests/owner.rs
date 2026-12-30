#[allow(dead_code)]
mod support;
use async_trait::async_trait;
use futures_util::{FutureExt, poll};
use rsi_mcp::{McpFactory, McpOwnerContract};
use rsi_meta::{
    ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, ResolvedFactory, Runtime,
    UpdateMode,
};
use rsi_settings_protocol::{SettingsAccessContract, SettingsContract};
use serde_json::json;
use std::sync::Arc;
use support::*;
use tokio_util::sync::CancellationToken;
#[allow(dead_code)]
#[path = "../../../../fixtures/rsi/execution/metadata.rs"]
mod execution_fixture;

#[tokio::test]
async fn ssh_refresh_does_not_nest_use_permits_and_revocation_precedes_credentials() {
    use std::sync::atomic::Ordering;
    let credentials = Arc::new(Credentials::default());
    let service = rsi_mcp::McpService::new(
        credentials.clone(),
        Arc::new(NoProcess),
        Arc::new(TestSandbox),
    );
    let target = rsi_execution::ExecutionTargetId::parse("a".repeat(32)).unwrap();
    let config = serde_json::from_value(json!({"servers":[{
        "id":"remote","enabled":true,"transport":{"kind":"ssh_stdio","target":target,"command":"fixture","cwd":"/tmp",
        "environment":{"TOKEN":{"kind":"credential","reference":{"owner":"rsi.mcp","slot":"fixture"}}}}
    }]})).unwrap();
    service.configure(config).await.unwrap();
    let gate = Arc::new(execution_fixture::Gate {
        maximum: Some(1),
        ..Default::default()
    });
    let lease = execution_fixture::lease(
        rsi_execution::ExecutionLocation::Ssh { target },
        gate.clone(),
        1,
    );
    // The inert backend rejects target-program resolution as Unsupported. Reaching
    // that boundary proves the sole permit was not consumed by an outer refresh.
    assert_eq!(
        service
            .refresh("remote", Some(lease.clone()), CancellationToken::new())
            .await
            .unwrap_err(),
        rsi_mcp::McpError::ProcessUnavailable
    );
    assert_eq!(credentials.resolutions.load(Ordering::SeqCst), 1);
    assert_eq!(gate.active.load(Ordering::SeqCst), 0);
    gate.revoked.store(true, Ordering::SeqCst);
    assert_eq!(
        service
            .refresh("remote", Some(lease), CancellationToken::new())
            .await
            .unwrap_err(),
        rsi_mcp::McpError::ProcessUnavailable
    );
    assert_eq!(credentials.resolutions.load(Ordering::SeqCst), 1);
    service.shutdown().await.unwrap();
}
#[derive(Debug)]
struct Capabilities;
#[async_trait]
impl PluginFactory for Capabilities {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(config.clone()))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.provide_local::<rsi_credentials_protocol::CredentialsResolveContract>(Arc::new(
            Credentials::default(),
        ))?;
        plan.provide_local::<rsi_sandbox::SandboxContract>(Arc::new(TestSandbox))?;
        plan.provide_local::<rsi_process::DuplexProcessContract>(Arc::new(NoProcess))
    }
}
async fn activate(
    runtime: &Runtime,
    id: &str,
    factory: impl PluginFactory,
    config: ConfigValue,
) -> rsi_meta::FiberHandle {
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(id, "fixture", UpdateMode::Replayable, Arc::new(factory)),
            config,
        )
        .await
        .unwrap()
}
async fn install_dependencies(runtime: &Runtime) -> [rsi_meta::FiberHandle; 3] {
    let provider = activate(
        runtime,
        "settings.provider",
        rsi_settings_testkit::MemorySettingsProviderFactory::new(json!({})),
        json!(null),
    )
    .await;
    let settings = activate(
        runtime,
        "settings",
        rsi_settings::SettingsFactory,
        json!(null),
    )
    .await;
    let capabilities = activate(runtime, "capabilities", Capabilities, json!(null)).await;
    [capabilities, settings, provider]
}

#[tokio::test]
async fn preparation_retains_one_copy_of_the_local_configuration() {
    let runtime = Runtime::default();
    let factory = ResolvedFactory::linked(
        "mcp",
        "fixture",
        UpdateMode::Replayable,
        Arc::new(McpFactory),
    );
    let retained = |config| {
        let proof = runtime.prepare(factory.clone(), config).unwrap();
        let usage = runtime.resource_snapshot().retained_plugin_bytes.current;
        drop(proof);
        usage
    };
    let empty = retained(json!({}));
    assert_eq!(
        retained(ConfigValue::Null),
        empty + "null".len() - "{}".len()
    );
    assert_eq!(
        retained(json!({"servers":[]})),
        empty + r#""servers":[]"#.len()
    );
    assert!(runtime.prepare(factory, json!({"servers":[{
        "id":"remote","transport":{"kind":"streamable_http","url":"https://example.invalid"}
    }]})).is_err());
    assert_eq!(runtime.resource_snapshot().retained_plugin_bytes.current, 0);
    assert!(runtime.shutdown().await.is_clean());
}

async fn check_empty_local(runtime: &Runtime) {
    let empty = activate(runtime, "mcp", McpFactory, ConfigValue::Null).await;
    assert!(
        runtime
            .root()
            .lookup_local::<McpOwnerContract>()
            .unwrap()
            .seed()
            .is_ok()
    );
    assert!(empty.dispose().await.is_clean());
}

#[tokio::test]
async fn saved_http_settings_require_explicit_verification_and_stdio_is_never_exported_in_settings()
{
    let fixture = HttpFixture::start(Mode::default()).await;
    let runtime = Runtime::default();
    let [capabilities, settings, provider] = install_dependencies(&runtime).await;
    check_empty_local(&runtime).await;

    let temporary = tempfile::tempdir().unwrap();
    let private = temporary.path().join("private");
    let stdio = json!({"servers":[{"id":"private-local","enabled":false,"transport":{"kind":"stdio","program":private.join("local-program"),"cwd":private.join("local-cwd"),"arguments":["private-launch-argument"],"environment":{"TOKEN":private_slot('a')}}}]});
    let mcp = activate(&runtime, "mcp", McpFactory, stdio.clone()).await;
    let owner = runtime.root().lookup_local::<McpOwnerContract>().unwrap();
    assert!(owner.seed().is_ok());
    assert!(owner.is_stdio("private-local"));
    assert_eq!(owner.http_transport("private-local").unwrap(), None);
    assert_eq!(owner.http_transport("fixture").unwrap(), None);
    check_unchanged_remote_keeps_seed(&owner, Vec::new());
    check_remote_rejection_and_abandonment(&runtime, &owner, stdio.clone()).await;
    let access = runtime
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    assert!(access.read("rsi.mcp").await.is_err());
    assert!(access.describe("rsi.mcp").await.is_err());
    let (version, editable) = owner.saved().await.unwrap();
    assert!(editable.servers.is_empty());
    let scope = runtime
        .root()
        .lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.mcp")
        .unwrap();
    let saved = scope
        .replace(
            version.revision,
            serde_json::to_value(fixture.config()).unwrap(),
        )
        .await
        .unwrap();
    assert!(owner.settings_pending());
    let pending = owner.observation(Some(&saved.version()));
    pending.validate().unwrap();
    assert_eq!(pending.fresh_error, Some(rsi_mcp::McpError::CatalogChanged));
    assert_eq!(
        owner.http_transport("fixture").unwrap(),
        Some(fixture.config().servers.remove(0).transport)
    );
    assert_eq!(owner.http_transport("Fixture").unwrap(), None);
    assert!(owner.seed().is_err());
    owner
        .refresh(
            rsi_mcp::Refresh::Explicit {
                server: Some("fixture"),
                allow_stdio: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!owner.settings_pending());
    let superseded = owner.observation(Some(&version));
    superseded.validate().unwrap();
    assert!(superseded.settings_pending);
    assert_eq!(
        superseded.fresh_error,
        Some(rsi_mcp::McpError::CatalogChanged)
    );
    let current = owner.observation(Some(&saved.version()));
    current.validate().unwrap();
    assert!(current.fresh_ready);
    assert!(owner.seed().is_ok());
    let mut managed = stdio;
    managed["servers"][0]["id"] = "editable".into();
    managed["servers"][0]["enabled"] = true.into();
    let config = serde_json::from_value(managed).unwrap();
    let (version, config) = owner.save(&saved.version(), config).await.unwrap();
    assert_eq!(config.servers.len(), 1);
    assert_eq!(config.servers[0].id, "editable");
    assert!(owner.is_stdio("editable"));
    assert_eq!(owner.http_transport("editable").unwrap(), None);
    assert_eq!(owner.saved().await.unwrap(), (version, config));
    assert_eq!(
        owner
            .refresh(
                rsi_mcp::Refresh::Explicit {
                    server: Some("editable"),
                    allow_stdio: false
                },
                CancellationToken::new()
            )
            .await,
        Err(rsi_mcp::McpError::ProcessUnavailable)
    );
    check_bulk_refresh(&owner, &fixture).await;
    assert!(mcp.dispose().await.is_clean());
    drop(owner);
    assert!(capabilities.dispose().await.is_clean());
    assert!(settings.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
    fixture.shutdown().await;
}

async fn check_bulk_refresh(owner: &rsi_mcp::McpOwner, healthy: &HttpFixture) {
    use rsi_mcp::{McpError, Refresh};
    let oversize = HttpFixture::start(Mode {
        oversize: true,
        ..Mode::default()
    })
    .await;
    let malformed = HttpFixture::start(Mode {
        wrong_id: true,
        ..Mode::default()
    })
    .await;
    let (version, mut input) = owner.saved().await.unwrap();
    // This catalog already contains an enabled local command. Bulk refresh
    // cannot launch it, even for a caller allowed to name a command.
    for (id, fixture) in [("z", &malformed), ("healthy", healthy), ("a", &oversize)] {
        let mut server = fixture.config().servers.remove(0);
        server.id = id.into();
        input.servers.push(server);
    }
    let (version, _) = owner.save(&version, input).await.unwrap();
    let stop = CancellationToken::new();
    owner
        .refresh(
            Refresh::Saved {
                version: &version,
                server: None,
            },
            stop.clone(),
        )
        .await
        .unwrap();
    assert!(owner.status().iter().all(|status| status.epoch == "0"));
    let result = owner
        .refresh(
            Refresh::Explicit {
                server: None,
                allow_stdio: true,
            },
            stop.clone(),
        )
        .await;
    assert_eq!(result, Err(McpError::Capacity));
    assert!(!stop.is_cancelled());
    let statuses = owner.status();
    let get = |id: &str| statuses.iter().find(|status| status.id == id).unwrap();
    assert_eq!(get("a").error, Some(McpError::Capacity));
    assert_eq!(get("z").error, Some(McpError::Protocol));
    assert!(get("healthy").ready);
    assert_eq!(get("editable").epoch, "0");
    oversize.shutdown().await;
    malformed.shutdown().await;
}

fn check_unchanged_remote_keeps_seed(owner: &rsi_mcp::McpOwner, config: Vec<rsi_mcp::SshServer>) {
    let before = owner.seed().unwrap();
    assert_eq!(owner.set_remote_stdio(config).now_or_never(), Some(Ok(())));
    assert!(!owner.settings_pending());
    assert_eq!(owner.seed().unwrap().sha256(), before.sha256());
}

fn private_slot(label: char) -> ConfigValue {
    json!({"kind":"credential","reference":{"owner":"rsi.mcp","slot": format!("managed-{}",label.to_string().repeat(32))}})
}

fn check_superseded_credentials(owner: &rsi_mcp::McpOwner) {
    let previous=serde_json::from_value(json!({"id":"local","enabled":false,
      "transport":{"kind":"stdio","program":"/fixture","cwd":"/tmp","environment":{
        "FIXED":private_slot('a'),"REMOTE":private_slot('b'),"SHARED":private_slot('c'),
        "PRIVATE":private_slot('d'),"NAMED":{"kind":"credential","reference":{"owner":"rsi.mcp","slot":"managed-account"}}
      }}
    })).unwrap();
    let saved=serde_json::from_value(json!({"servers":[{"id":"shared","enabled":false,
      "transport":{"kind":"streamable_http","url":"https://example.invalid","credential":private_slot('c')["reference"]}}]})).unwrap();
    let retired = owner.retired_credentials(&previous, &saved);
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].slot(), private_slot('d')["reference"]["slot"]);
}

async fn check_remote_rejection_and_abandonment(
    runtime: &Runtime,
    owner: &rsi_mcp::McpOwner,
    stdio: ConfigValue,
) {
    let remote = |id: &str| {
        serde_json::from_value::<Vec<rsi_mcp::SshServer>>(json!([{
            "id":id,"enabled":false,"transport":{
            "target":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","command":"fixture","cwd":"/tmp","environment":{"TOKEN":private_slot('b')}}
        }]))
        .unwrap()
    };
    owner.set_remote_stdio(remote("remote-good")).await.unwrap();
    check_superseded_credentials(owner);
    let (version, original) = owner.saved().await.unwrap();
    for id in ["private-local", "remote-good"] {
        let conflict = serde_json::from_value(json!({"servers":[{
            "id":id,"transport":{"kind":"streamable_http","url":"https://example.invalid"}
        }]}))
        .unwrap();
        assert!(matches!(
            owner.save(&version, conflict).await,
            Err(rsi_settings_protocol::SettingsError::InvalidInput(_))
        ));
    }
    assert_eq!(owner.saved().await.unwrap(), (version, original));
    assert!(!owner.settings_pending());
    check_unchanged_remote_keeps_seed(owner, remote("remote-good"));
    assert_eq!(
        owner.set_remote_stdio(remote("private-local")).await,
        Err(rsi_mcp::McpError::Protocol)
    );
    assert!(owner.is_ssh_stdio("remote-good"));
    assert!(!owner.is_ssh_stdio("private-local"));
    assert!(!owner.settings_pending());
    owner
        .refresh(
            rsi_mcp::Refresh::Explicit {
                server: None,
                allow_stdio: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    {
        let service = runtime
            .root()
            .lookup_local::<rsi_mcp::McpContract>()
            .unwrap();
        let mut busy: rsi_mcp::McpConfig = serde_json::from_value(stdio).unwrap();
        busy.servers.extend(
            remote("intervening")
                .into_iter()
                .map(rsi_mcp::ServerConfig::from),
        );
        let mut configure = std::pin::pin!(service.configure(busy.clone()));
        assert!(poll!(&mut configure).is_pending());
        assert_eq!(
            owner.set_remote_stdio(remote("remote-busy")).await,
            Err(rsi_mcp::McpError::Busy)
        );
        assert!(owner.is_ssh_stdio("remote-good"));
        assert!(!owner.is_ssh_stdio("remote-busy"));
        assert!(!owner.settings_pending());
        configure.await.unwrap();
        assert!(
            owner
                .set_remote_stdio(remote("remote-new"))
                .now_or_never()
                .is_none()
        );
        assert!(owner.is_ssh_stdio("remote-new"));
        assert!(owner.settings_pending());
        // Let the already accepted retirement release configuration admission.
        tokio::task::yield_now().await;
        assert!(owner.settings_pending());
        assert!(owner.seed().is_err());
        // Intervene again so reapplying the accepted inputs also has an entry to retire.
        service.configure(busy).await.unwrap();
        assert!(
            owner
                .set_remote_stdio(remote("remote-new"))
                .now_or_never()
                .is_none()
        );
        assert!(owner.settings_pending());
        assert!(owner.seed().is_err());
        tokio::task::yield_now().await;
        owner
            .refresh(
                rsi_mcp::Refresh::Explicit {
                    server: None,
                    allow_stdio: false,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!owner.settings_pending());
        assert!(owner.is_ssh_stdio("remote-new"));
    }
}
