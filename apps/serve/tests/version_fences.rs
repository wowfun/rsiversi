#![cfg(any(unix, windows))]

use async_trait::async_trait;
use rsi::{
    AddonScope,
    application_services::{LocalBrowserAdministration, LocalBrowserAdministrationContract},
};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    API_WIRE_VERSION, ApiDispatchContract, AuthenticatedDevice, ConnectionDescription,
    ConnectionDescriptionContract, DeviceAuthentication, DeviceAuthenticationContract, DeviceId,
    DeviceRecord, EndpointId, HostEpoch, HostGenerationContract, ProtocolDescriptor,
    RegisteredDevice,
};
use rsi_credentials_protocol::SecretValue;
use rsi_host::{HostBuilder, HostPaths, Profile, ProfileEntry};
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, UpdateMode};
use rsi_packages::{
    Export, ExportKind, FileRecord, InstallSource, Interface, Manifest, PackageStore, Provenance,
};
use rsi_service_host::{
    HostOwnerLease, HostOwnerMetadata, HostOwnerMode, ServiceHostPaths, ServiceOwnerContract,
    ServiceOwnerFactory, connect_local_service,
};
use rsi_web_assets::{BOOTSTRAP_FILES, pairing_receipt};
use rsi_web_control::{Assets, Command, Reply, Request, decode_frame, encode_frame};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct StubAuth {
    device: DeviceId,
}

impl DeviceAuthentication for StubAuth {
    fn authenticate(&self, _token: &SecretValue) -> rsi_api_protocol::Result<AuthenticatedDevice> {
        Ok(AuthenticatedDevice {
            id: self.device.clone(),
            revoked: CancellationToken::new(),
        })
    }
}

#[derive(Debug)]
struct StubBrowserAdmin {
    device: DeviceId,
}

#[async_trait]
impl LocalBrowserAdministration for StubBrowserAdmin {
    async fn launch(&self) -> rsi_api_protocol::Result<RegisteredDevice> {
        Ok(RegisteredDevice {
            record: DeviceRecord {
                id: self.device.clone(),
                label: "local-browser".into(),
            },
            token: SecretValue::new("a".repeat(64)).unwrap(),
        })
    }
}

#[derive(Debug)]
struct StubResidentDeps {
    epoch: HostEpoch,
    endpoint_id: EndpointId,
}

#[async_trait]
impl PluginFactory for StubResidentDeps {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(ConfigValue::Null))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let exec = plan.context().runtime().execution().clone();
        let registry: Arc<dyn rsi_api_protocol::ApiDispatch> = Arc::new(ApiRegistry::new(exec));
        let device = DeviceId::from_bytes([7; 16]);
        let desc = Arc::new(ConnectionDescription {
            wire_version: API_WIRE_VERSION,
            endpoint_id: self.endpoint_id.clone(),
            host_epoch: self.epoch.clone(),
        });
        let auth: Arc<dyn DeviceAuthentication> = Arc::new(StubAuth {
            device: device.clone(),
        });
        let admin: Arc<dyn LocalBrowserAdministration> = Arc::new(StubBrowserAdmin { device });

        let s1 = plan
            .context()
            .provide_local::<ApiDispatchContract>(registry)?;
        let s2 = plan
            .context()
            .provide_local::<ConnectionDescriptionContract>(desc)?;
        let s3 = plan
            .context()
            .provide_local::<DeviceAuthenticationContract>(auth)?;
        let s4 = plan
            .context()
            .provide_local::<LocalBrowserAdministrationContract>(admin)?;
        plan.defer(
            "drop stub resident supplies",
            Box::new(move || {
                Box::pin(async move {
                    drop((s1, s2, s3, s4));
                    Ok(())
                })
            }),
        )
    }
}

fn write_web_bundle_dir(dir: &Path, bridge_version: u32) {
    std::fs::create_dir_all(dir).unwrap();
    for file in BOOTSTRAP_FILES {
        std::fs::write(dir.join(file), file.as_bytes()).unwrap();
    }
    let mut renderers = Vec::new();
    for (index, name) in ["standard.js", "file-preview.js"].into_iter().enumerate() {
        std::fs::write(dir.join(name), name.as_bytes()).unwrap();
        renderers.push(json!({
            "id": format!("fixture.renderer{index}"),
            "abi": 1,
            "entry": name,
            "files": [{ "name": name, "sha256": format!("{:x}", Sha256::digest(name.as_bytes())) }],
            "schemas": [{ "name": format!("fixture.model{index}"), "version": 1 }],
            "capabilities": ["invoke"],
            "surfaces": ["pane"],
        }));
    }
    std::fs::write(
        dir.join("ui-renderers.json"),
        serde_json::to_vec(&json!({ "format": 1, "renderers": renderers })).unwrap(),
    )
    .unwrap();
    let receipt = pairing_receipt(
        dir,
        &"b".repeat(64),
        ProtocolDescriptor {
            name: "rsi.desktop.bridge".into(),
            version: bridge_version,
        },
    )
    .unwrap();
    std::fs::write(dir.join("rsi-build.json"), receipt).unwrap();
}

fn install_legacy_v3_web_package(paths: &HostPaths, scratch: &Path) {
    let pkg_src = scratch.join("legacy-v3-web");
    let assets_dir = pkg_src.join("assets");
    write_web_bundle_dir(&assets_dir, 6);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&pkg_src, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&assets_dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let bytes = std::fs::read(entry.path()).unwrap();
        files.push(FileRecord {
            path: format!("assets/{name}"),
            bytes: bytes.len() as u64,
            digest: format!("{:x}", Sha256::digest(&bytes)),
            executable: false,
        });
    }
    let mut exports = BTreeMap::new();
    exports.insert(
        "web".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "assets".into(),
            index_digest: None,
        },
    );
    let manifest = Manifest {
        format: 2,
        name: "web".into(),
        version: "0.0.1".into(),
        target: "portable".into(),
        dependencies: vec![],
        files,
        exports,
        requires: vec![Interface {
            name: "rsi-web-assets-api".into(),
            version: 3,
        }],
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let store = PackageStore::open(&paths.data().join("packages")).unwrap();
    store
        .install(
            &[InstallSource {
                directory: pkg_src,
                manifest: manifest_bytes,
                provenance: Provenance::Local,
            }],
            &[],
            &[Interface {
                name: "rsi-web-assets-api".into(),
                version: 3,
            }],
            "portable",
        )
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn incompatible_web_and_desktop_bridge_rejected_before_ready() {
    let temp = tempfile::Builder::new()
        .prefix("rsi-vf-")
        .tempdir()
        .unwrap();
    let config = temp.path().join("cfg");
    let data = temp.path().join("dat");
    let state = temp.path().join("st");
    let cache = temp.path().join("cch");
    let scratch = temp.path().join("tmp");
    for d in [&config, &data, &state, &cache, &scratch] {
        std::fs::create_dir_all(d).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let paths = HostPaths::new(config, data, state, cache, scratch).unwrap();
    install_legacy_v3_web_package(&paths, temp.path());

    let sh_paths = ServiceHostPaths::from_host_paths(&paths).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(sh_paths.runtime_directory()).unwrap();
        std::fs::set_permissions(
            sh_paths.runtime_directory(),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
    let epoch = HostEpoch::from_bytes([5; 16]);
    let endpoint_id = EndpointId::from_bytes([8; 16]);
    let owner_lease = Arc::new(HostOwnerLease::try_acquire(sh_paths.clone()).unwrap());
    let owner_meta = HostOwnerMetadata::current(
        HostOwnerMode::Daemon,
        "a".repeat(64),
        epoch.clone(),
        endpoint_id.clone(),
        Some(sh_paths.socket().to_path_buf()),
    )
    .unwrap();
    owner_lease.publish(&owner_meta).unwrap();

    let mut builder = HostBuilder::new(paths.clone());
    builder
        .register_local_contract::<HostGenerationContract>()
        .unwrap();
    builder
        .register_local_contract::<ServiceOwnerContract>()
        .unwrap();
    builder
        .register_local_contract::<ApiDispatchContract>()
        .unwrap();
    builder
        .register_local_contract::<ConnectionDescriptionContract>()
        .unwrap();
    builder
        .register_local_contract::<DeviceAuthenticationContract>()
        .unwrap();
    builder
        .register_local_contract::<LocalBrowserAdministrationContract>()
        .unwrap();

    builder
        .register_linked(
            "rsi.service.owner",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(ServiceOwnerFactory::new(owner_lease, epoch.clone())),
        )
        .unwrap();
    builder
        .register_linked(
            "stub.deps",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(StubResidentDeps {
                epoch: epoch.clone(),
                endpoint_id,
            }),
        )
        .unwrap();
    let addons = rsi_serve::service_addons(paths.clone()).unwrap();
    addons
        .register_into(&mut builder, AddonScope::Service)
        .unwrap();

    let running = builder
        .build()
        .unwrap()
        .start(Profile::new(vec![
            ProfileEntry::new("owner", "rsi.service.owner", ConfigValue::Null),
            ProfileEntry::new("deps", "stub.deps", ConfigValue::Null),
            ProfileEntry::new("web", "rsi.service.web", ConfigValue::Null),
        ]))
        .await
        .unwrap();

    let owner = sh_paths
        .read_metadata()
        .unwrap()
        .expect("active host owner");

    // 1. Pre-upgrade `rsi-web-assets-api` v3 package is rejected BEFORE HTTP Listener Ready with reinstall diagnostic!
    let msg1 = rsi_serve::request_listener(
        &owner,
        Command::Launch {
            port: Some(0),
            assets: Some(Assets::Package {
                package: "web".into(),
                export: "web".into(),
            }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        msg1.contains("reinstall the web package"),
        "expected reinstall diagnostic for legacy v3 web package, got: {msg1}"
    );

    // 2. Legacy `rsi.web.control` v4 client is rejected BEFORE starting any listener!
    let mut raw_stream = connect_local_service(&owner, "web").await.unwrap();
    encode_frame(
        &mut raw_stream,
        &Request {
            epoch: owner.host_epoch.clone(),
            protocol: ProtocolDescriptor {
                name: "rsi.web.control".into(),
                version: 4,
            },
            command: Command::Status {},
        },
    )
    .await
    .unwrap();
    let Reply::Error { message: msg2 } = decode_frame::<Reply>(&mut raw_stream).await.unwrap()
    else {
        panic!("expected Reply::Error for legacy v4 web.control");
    };
    assert!(msg2.contains("interface differs"), "got: {msg2}");
    drop(raw_stream);

    // 3. Legacy `rsi.desktop.bridge` v5 Desktop client is rejected BEFORE Listener/Window Ready!
    let v6_bundle_dir = temp.path().join("bundle-v6");
    write_web_bundle_dir(&v6_bundle_dir, 6);
    let msg3 = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory {
                path: v6_bundle_dir.clone(),
            },
            desktop_bridge: ProtocolDescriptor {
                name: "rsi.desktop.bridge".into(),
                version: 5,
            },
        },
    )
    .await
    .unwrap_err();
    assert!(
        msg3.contains("rsi.desktop.bridge v5")
            && msg3.contains("rsi.desktop.bridge v6")
            && msg3.contains("Reinstall or update"),
        "got: {msg3}"
    );

    // 4. Web bundle declaring legacy `rsi.desktop.bridge` v5 in `rsi-build.json` is rejected BEFORE Ready!
    let v5_bundle_dir = temp.path().join("bundle-v5");
    write_web_bundle_dir(&v5_bundle_dir, 5);
    let msg4 = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory {
                path: v5_bundle_dir,
            },
            desktop_bridge: rsi_desktop_bridge::protocol_descriptor(),
        },
    )
    .await
    .unwrap_err();
    assert!(
        msg4.contains("rsi.desktop.bridge v5")
            && msg4.contains("rsi.desktop.bridge v6")
            && msg4.contains("Update the Web or Desktop package"),
        "got: {msg4}"
    );

    // 5. Compatible v6 bundle + v6 Desktop client succeeds cleanly!
    let (s5, r5) = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory {
                path: v6_bundle_dir,
            },
            desktop_bridge: rsi_desktop_bridge::protocol_descriptor(),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(r5, Reply::Ready { .. }),
        "expected Ready, got {r5:?}"
    );
    drop(s5);

    // 6. Legacy `rsi.extension.transport` v2 companion handshake is rejected before Ready!
    let v2_err = rsi_extension::verify_handshake_reply(&json!({"protocol": 2})).unwrap_err();
    assert!(
        v2_err.contains("v2")
            && v2_err.contains("rsi.extension.transport v3")
            && v2_err.contains("reinstall"),
        "got: {v2_err}"
    );

    assert!(running.shutdown().await.is_clean());
}
