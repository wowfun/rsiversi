#![cfg(unix)]

use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_settings::SettingsFactory;
use rsi_settings_local::LocalSettingsFactory;
use rsi_settings_protocol::{SettingsContract, SettingsError, SettingsSpec, ValidateWith};
use serde_json::{Value, json};
use std::fs;
use std::sync::Arc;

fn linked(id: &str, factory: Arc<dyn rsi_meta::PluginFactory>) -> ResolvedFactory {
    ResolvedFactory::linked(id, "test", UpdateMode::Replayable, factory)
}

#[cfg(target_os = "linux")]
#[test]
fn fifo_documents_reject_and_settle_without_a_writer_or_with_an_open_writer() {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };
    for mode in ["empty", "writer"] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "fifo_document_probe_child", "--nocapture"])
            .env("RSI_SETTINGS_FIFO_PROBE", mode)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "FIFO {mode} child failed");
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("FIFO {mode} activation/shutdown did not settle");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn fifo_document_probe_child() {
    let Ok(mode) = std::env::var("RSI_SETTINGS_FIFO_PROBE") else {
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let _writer = (mode == "writer").then(|| {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap()
    });
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let runtime = Runtime::default();
        let result = runtime
            .root()
            .apply(
                linked("fifo", Arc::new(LocalSettingsFactory)),
                json!({"path":path}),
            )
            .await;
        let fiber = result.unwrap();
        assert!(matches!(
            fiber.snapshot().state,
            rsi_meta::FiberState::Failed(_)
        ));
        assert!(
            runtime
                .root()
                .lookup_local::<rsi_settings_protocol::SettingsProviderContract>()
                .is_none()
        );
        assert!(runtime.shutdown().await.is_clean());
    });
}

#[tokio::test]
async fn nested_settings_writes_preserve_existing_permissions_and_reopen() {
    use rsi_settings_protocol::SettingsProviderContract;
    use std::os::unix::fs::PermissionsExt as _;
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let parent = root.join("settings-parent").join("settings-leaf");
    let path = parent.join("settings.json");
    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked("settings", Arc::new(LocalSettingsFactory)),
            json!({"path":path}),
        )
        .await
        .unwrap();
    let settings = runtime
        .root()
        .lookup_local::<SettingsProviderContract>()
        .unwrap();
    let first: rsi_settings_protocol::SettingsSection = json!(1).try_into().unwrap();
    let second: rsi_settings_protocol::SettingsSection = json!(2).try_into().unwrap();
    settings
        .compare_and_set("fixture", None, Some(first.clone()))
        .await
        .unwrap();
    settings
        .compare_and_set("fixture", Some(first), Some(second.clone()))
        .await
        .unwrap();
    assert_eq!(
        settings.initial_document().await.unwrap()["fixture"],
        second
    );
    assert_eq!(settings.load().await.unwrap()["fixture"], second);
    for created in [root.join("settings-parent"), parent] {
        assert_eq!(
            fs::metadata(created).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o755
    );
    drop(settings);
    assert!(provider.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        json!({"fixture":2})
    );
}

#[tokio::test]
async fn local_write_preserves_unloaded_namespaces_and_detects_external_change() {
    let temporary = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = temporary.path().join("settings.json");
    fs::write(&path, br#"{"loaded":{"value":1},"unloaded":{"keep":true}}"#).unwrap();
    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked("rsi.settings.local", Arc::new(LocalSettingsFactory)),
            json!({"path":path}),
        )
        .await
        .unwrap();
    let service = runtime
        .root()
        .apply(
            linked("rsi.settings", Arc::new(SettingsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings
        .register(SettingsSpec {
            namespace: "loaded".into(),
            defaults: json!({}),
            base: json!({}),
            metadata: rsi_settings_protocol::SettingsMetadata {
                schema: serde_json::json!({"type":"object"}),
                applies: rsi_settings_protocol::SettingsApply::Live,
                description: "Fixture values apply live".into(),
                sensitive_fields: vec![],
            },
            validator: Arc::new(ValidateWith(|_: &Value| Ok(()))),
        })
        .unwrap();
    registration
        .scope
        .replace(0, json!({"value":2}))
        .await
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(temporary.path()).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    let document: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(document["unloaded"], json!({"keep":true}));

    fs::write(&path, br#"{"loaded":{"value":3},"unloaded":{"keep":true}}"#).unwrap();
    assert_eq!(
        registration.scope.replace(1, json!({"value":4})).await,
        Err(SettingsError::ConcurrentDocumentChange)
    );
    assert_eq!(*registration.scope.get().unwrap().value, json!({"value":2}));

    drop(registration);
    drop(settings);
    assert!(service.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
}

#[cfg(unix)]
#[tokio::test]
async fn preplaced_temporary_symlinks_cannot_overwrite_their_target() {
    use std::os::unix::fs::symlink;

    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("settings.json");
    fs::write(&path, br#"{"loaded":{"value":1}}"#).unwrap();
    let victim = temporary.path().join("victim");
    fs::write(&victim, b"keep me").unwrap();
    for sequence in 0..512 {
        symlink(
            &victim,
            temporary.path().join(format!(
                ".settings.json.{}.{sequence}.tmp",
                std::process::id()
            )),
        )
        .unwrap();
    }

    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked("rsi.settings.local", Arc::new(LocalSettingsFactory)),
            json!({"path":path}),
        )
        .await
        .unwrap();
    let service = runtime
        .root()
        .apply(
            linked("rsi.settings", Arc::new(SettingsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let registration = runtime
        .root()
        .lookup_local::<SettingsContract>()
        .unwrap()
        .register(SettingsSpec {
            namespace: "loaded".into(),
            defaults: json!({}),
            base: json!({}),
            metadata: rsi_settings_protocol::SettingsMetadata {
                schema: serde_json::json!({"type":"object"}),
                applies: rsi_settings_protocol::SettingsApply::Live,
                description: "Fixture values apply live".into(),
                sensitive_fields: vec![],
            },
            validator: Arc::new(ValidateWith(|_: &Value| Ok(()))),
        })
        .unwrap();

    let _result = registration.scope.replace(0, json!({"value":2})).await;
    assert_eq!(fs::read(&victim).unwrap(), b"keep me");

    drop(registration);
    assert!(service.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
}

#[cfg(unix)]
#[tokio::test]
async fn preplaced_lock_symlink_is_rejected_without_chmodding_its_target() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("settings.json");
    fs::write(&path, br#"{"loaded":{"value":1}}"#).unwrap();
    let victim = temporary.path().join("victim");
    fs::write(&victim, b"keep me").unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&victim, temporary.path().join(".settings.json.lock")).unwrap();

    let runtime = Runtime::default();
    let provider = runtime
        .root()
        .apply(
            linked("rsi.settings.local", Arc::new(LocalSettingsFactory)),
            json!({"path":path}),
        )
        .await
        .unwrap();
    let service = runtime
        .root()
        .apply(
            linked("rsi.settings", Arc::new(SettingsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
    let registration = settings
        .register(SettingsSpec {
            namespace: "loaded".into(),
            defaults: json!({}),
            base: json!({}),
            metadata: rsi_settings_protocol::SettingsMetadata {
                schema: serde_json::json!({"type":"object"}),
                applies: rsi_settings_protocol::SettingsApply::Live,
                description: "Fixture values apply live".into(),
                sensitive_fields: vec![],
            },
            validator: Arc::new(ValidateWith(|_: &Value| Ok(()))),
        })
        .unwrap();

    assert!(
        registration
            .scope
            .replace(0, json!({"value":2}))
            .await
            .is_err(),
        "a lock symlink must fail closed"
    );
    assert_eq!(
        fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
        0o644
    );

    drop(registration);
    drop(settings);
    assert!(service.dispose().await.is_clean());
    assert!(provider.dispose().await.is_clean());
}
