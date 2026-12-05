#![cfg(any(unix, windows))]
#![allow(
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::needless_raw_string_hashes
)]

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

fn install_legacy_v4_web_package(paths: &HostPaths, scratch: &Path) {
    let pkg_src = scratch.join("legacy-v4-web");
    let assets_dir = pkg_src.join("assets");
    write_web_bundle_dir(&assets_dir, 7);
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
            version: 4,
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
                version: 4,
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
    install_legacy_v4_web_package(&paths, temp.path());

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

    // 1. Pre-upgrade `rsi-web-assets-api` v4 package is rejected BEFORE HTTP Listener Ready with reinstall diagnostic!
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
        "expected reinstall diagnostic for legacy v4 web package, got: {msg1}"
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

    // 3. Legacy `rsi.desktop.bridge` v7 Desktop client is rejected BEFORE Listener/Window Ready!
    let v8_bundle_dir = temp.path().join("bundle-v8");
    write_web_bundle_dir(&v8_bundle_dir, 8);
    let msg3 = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory {
                path: v8_bundle_dir.clone(),
            },
            desktop_bridge: ProtocolDescriptor {
                name: "rsi.desktop.bridge".into(),
                version: 7,
            },
        },
    )
    .await
    .unwrap_err();
    assert!(
        msg3.contains("rsi.desktop.bridge v7")
            && msg3.contains("rsi.desktop.bridge v8")
            && msg3.contains("Reinstall or update"),
        "got: {msg3}"
    );

    // 4. Web bundle declaring legacy `rsi.desktop.bridge` v7 in `rsi-build.json` is rejected BEFORE Ready!
    let v7_bundle_dir = temp.path().join("bundle-v7");
    write_web_bundle_dir(&v7_bundle_dir, 7);
    let msg4 = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory {
                path: v7_bundle_dir,
            },
            desktop_bridge: rsi_desktop_bridge::protocol_descriptor(),
        },
    )
    .await
    .unwrap_err();
    assert!(
        msg4.contains("rsi.desktop.bridge v7")
            && msg4.contains("rsi.desktop.bridge v8")
            && msg4.contains("Update the Web or Desktop package"),
        "got: {msg4}"
    );

    // 4b. R39: Receiptless Web bundle declaring `<meta name="rsi-desktop-bridge" content="rsi.desktop.bridge/7">` is ALSO rejected BEFORE Ready!
    let receiptless_v7_dir = temp.path().join("receiptless-v7");
    std::fs::create_dir_all(&receiptless_v7_dir).unwrap();
    std::fs::write(
        receiptless_v7_dir.join("index.html"),
        br#"<!doctype html><html><head><meta name="rsi-desktop-bridge" content="rsi.desktop.bridge/7"></head><body></body></html>"#,
    )
    .unwrap();
    let msg4b = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory {
                path: receiptless_v7_dir,
            },
            desktop_bridge: rsi_desktop_bridge::protocol_descriptor(),
        },
    )
    .await
    .unwrap_err();
    assert!(
        msg4b.contains("rsi.desktop.bridge v7") && msg4b.contains("rsi.desktop.bridge v8"),
        "R39: receiptless stale Desktop Bridge meta tag must fail pre-window admission, got: {msg4b}"
    );

    // 5. Compatible v8 bundle + v8 Desktop client succeeds cleanly!
    let (s5, r5) = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory {
                path: v8_bundle_dir,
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

fn find_node_executable() -> std::path::PathBuf {
    if let Ok(explicit) = std::env::var("RSI_EXTENSION_NODE") {
        let p = std::path::PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }
    let bin_name = if cfg!(windows) { "node.exe" } else { "node" };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME") {
        let nvm_dir = std::path::PathBuf::from(home).join(".nvm/versions/node");
        if let Ok(entries) = std::fs::read_dir(nvm_dir) {
            let mut candidates: Vec<std::path::PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path().join("bin/node"))
                .filter(|p| p.is_file())
                .collect();
            candidates.sort();
            if let Some(newest) = candidates.pop() {
                return newest;
            }
        }
    }
    panic!("Node executable not found on RSI_EXTENSION_NODE, PATH, or ~/.nvm/versions/node");
}

fn pack_payload_tree(files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
    let mut entries = Vec::with_capacity(files.len());
    let mut payload = Vec::new();
    for &(path, bytes) in files {
        entries.push(json!({
            "path": path,
            "bytes": bytes.len(),
            "digest": format!("{:x}", Sha256::digest(bytes)),
            "executable": false,
        }));
        payload.extend_from_slice(bytes);
    }
    let header_bytes = serde_json::to_vec(&json!({
        "format": 1,
        "files": entries,
    }))
    .unwrap();
    let mut out = Vec::with_capacity(12 + header_bytes.len() + payload.len());
    out.extend_from_slice(b"RSITREE1");
    out.extend_from_slice(&(u32::try_from(header_bytes.len()).unwrap()).to_le_bytes());
    out.extend_from_slice(&header_bytes);
    let index_digest = format!("{:x}", Sha256::digest(&out));
    out.extend_from_slice(&payload);
    (out, index_digest)
}

fn install_v4_web_and_plugin_packages(paths: &HostPaths, scratch: &Path) {
    let web_src = scratch.join("v4-web-pkg");
    let web_assets = web_src.join("assets");
    write_web_bundle_dir(&web_assets, 7);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&web_src, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let (workbench_tree, workbench_idx) = pack_payload_tree(&[
        (
            "index.html",
            b"<!doctype html><html><head><title>RSIversi</title></head><body><div id=\"root\"></div><script type=\"module\" src=\"/document/assets/main.js\"></script></body></html>",
        ),
        ("assets/main.js", b"console.log('leased workbench');\n"),
        ("assets/workbench.css", b":root { color-scheme: light dark; }\n"),
    ]);
    std::fs::write(web_src.join("workbench.tree"), &workbench_tree).unwrap();

    let mut web_files = Vec::new();
    for entry in std::fs::read_dir(&web_assets).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let bytes = std::fs::read(entry.path()).unwrap();
        web_files.push(FileRecord {
            path: format!("assets/{name}"),
            bytes: bytes.len() as u64,
            digest: format!("{:x}", Sha256::digest(&bytes)),
            executable: false,
        });
    }
    web_files.push(FileRecord {
        path: "workbench.tree".into(),
        bytes: workbench_tree.len() as u64,
        digest: format!("{:x}", Sha256::digest(&workbench_tree)),
        executable: false,
    });
    let mut web_exports = BTreeMap::new();
    web_exports.insert(
        "web".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "assets".into(),
            index_digest: None,
        },
    );
    web_exports.insert(
        "workbench".into(),
        Export {
            kind: ExportKind::PayloadTree,
            path: "workbench.tree".into(),
            index_digest: Some(workbench_idx),
        },
    );
    let web_manifest = Manifest {
        format: 2,
        name: "web".into(),
        version: "0.1.0".into(),
        target: "portable".into(),
        dependencies: vec![],
        files: web_files,
        exports: web_exports,
        requires: vec![rsi_web_assets_api::protocol_descriptor()],
    };

    let ext_src = scratch.join("ext-live-pkg");
    std::fs::create_dir_all(ext_src.join("web")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&ext_src, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let host_js = br#"import { createInterface } from 'node:readline';
const generation = process.argv[2];
function send(message) {
  process.stdout.write(`${JSON.stringify({ generation, message })}\n`);
}
createInterface({ input: process.stdin }).on('line', (line) => {
  if (!line) return;
  const { message } = JSON.parse(line);
  if (message.kind !== 'request') return;
  const { id, method, payload } = message;
  if (method === 'extension.hello') {
    send({ kind: 'reply', id, result: { status: 'ok', value: { protocol: 3 } } });
    return;
  }
  if (method === 'extension.ping' || method === 'plugin_host.release_view') {
    send({ kind: 'reply', id, result: { status: 'ok', value: { ok: true } } });
    return;
  }
  if (method === 'extension.close') {
    send({ kind: 'reply', id, result: { status: 'ok', value: null } });
    process.exit(0);
    return;
  }
  if (method === 'plugin_host.activate') {
    send({
      kind: 'reply',
      id,
      result: { status: 'ok', value: { routes: { hook: 'public_webhook' } } },
    });
    return;
  }
  if (method === 'plugin_host.http_request') {
    const out = Buffer.from(JSON.stringify({ ok: true, path: payload.path })).toString('base64');
    send({
      kind: 'reply',
      id,
      result: {
        status: 'ok',
        value: {
          status: 200,
          headers: [['content-type', 'application/json']],
          body_base64: out,
        },
      },
    });
    return;
  }
  if (method === 'plugin_host.capture_view') {
    send({
      kind: 'reply',
      id,
      result: {
        status: 'ok',
        value: {
          tools: [
            {
              registration: 'reg-live-echo',
              name: 'live_plugin_echo',
              description: 'Echoes live plugin input',
              parameters: { type: 'object' },
            },
          ],
        },
      },
    });
    return;
  }
  if (method === 'plugin_host.invoke_tool') {
    send({
      kind: 'reply',
      id,
      result: { status: 'ok', value: { echoed: payload.arguments } },
    });
    return;
  }
  send({ kind: 'reply', id, result: { status: 'ok', value: null } });
});
"#;
    let (host_tree, host_idx) = pack_payload_tree(&[("entry.mjs", host_js.as_slice())]);
    std::fs::write(ext_src.join("host.rsitree"), &host_tree).unwrap();
    let process_json = serde_json::to_vec(&json!({
        "format": 1,
        "cwd": { "package": null, "payload": "host", "path": "" },
        "arguments": [
            { "kind": "path", "location": { "package": null, "payload": "host", "path": "entry.mjs" } },
            { "kind": "generation" }
        ]
    }))
    .unwrap();
    std::fs::write(ext_src.join("process.json"), &process_json).unwrap();

    let index_js = b"export function activate() {}\n";
    let style_css = b".ext-live { display: block; }\n";
    std::fs::write(ext_src.join("web/index.js"), index_js).unwrap();
    std::fs::write(ext_src.join("web/style.css"), style_css).unwrap();

    let ext_rel_files = [
        ("host.rsitree", host_tree.as_slice()),
        ("process.json", process_json.as_slice()),
        ("web/index.js", index_js.as_slice()),
        ("web/style.css", style_css.as_slice()),
    ];
    let ext_files: Vec<FileRecord> = ext_rel_files
        .into_iter()
        .map(|(path, bytes)| FileRecord {
            path: path.into(),
            bytes: bytes.len() as u64,
            digest: format!("{:x}", Sha256::digest(bytes)),
            executable: false,
        })
        .collect();
    let mut ext_exports = BTreeMap::new();
    ext_exports.insert(
        "host".into(),
        Export {
            kind: ExportKind::PayloadTree,
            path: "host.rsitree".into(),
            index_digest: Some(host_idx),
        },
    );
    ext_exports.insert(
        "extension".into(),
        Export {
            kind: ExportKind::ProcessExtension,
            path: "process.json".into(),
            index_digest: None,
        },
    );
    ext_exports.insert(
        "web".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "web".into(),
            index_digest: None,
        },
    );
    let ext_manifest = Manifest {
        format: 2,
        name: "ext.live".into(),
        version: "0.1.0".into(),
        target: "portable".into(),
        dependencies: vec![],
        files: ext_files,
        exports: ext_exports,
        requires: vec![
            Interface {
                name: "rsi.extension.process".into(),
                version: 2,
            },
            rsi_plugin_host::wire_contract(),
            rsi_web_assets_api::protocol_descriptor(),
        ],
    };

    let store = PackageStore::open(&paths.data().join("packages")).unwrap();
    store
        .install(
            &[
                InstallSource {
                    directory: web_src,
                    manifest: serde_json::to_vec(&web_manifest).unwrap(),
                    provenance: Provenance::Local,
                },
                InstallSource {
                    directory: ext_src,
                    manifest: serde_json::to_vec(&ext_manifest).unwrap(),
                    provenance: Provenance::Local,
                },
            ],
            &[],
            &rsi_serve::supported_protocols(),
            "portable",
        )
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn real_plugin_host_activation_api_only_http_forwarding_and_live_refresh() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let node_bin = find_node_executable();
    let temp = tempfile::Builder::new()
        .prefix("rsi-ph-serve-")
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
    let paths = HostPaths::new(config, data.clone(), state.clone(), cache, scratch).unwrap();
    install_v4_web_and_plugin_packages(&paths, temp.path());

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
    let epoch = HostEpoch::from_bytes([9; 16]);
    let endpoint_id = EndpointId::from_bytes([4; 16]);
    let owner_lease = Arc::new(HostOwnerLease::try_acquire(sh_paths.clone()).unwrap());
    let owner_meta = HostOwnerMetadata::current(
        HostOwnerMode::Daemon,
        "b".repeat(64),
        epoch.clone(),
        endpoint_id.clone(),
        Some(sh_paths.socket().to_path_buf()),
    )
    .unwrap();
    owner_lease.publish(&owner_meta).unwrap();

    #[cfg(windows)]
    let node_env: Vec<(String, String)> = std::env::var("SystemRoot")
        .into_iter()
        .map(|v| ("SystemRoot".into(), v))
        .collect();
    #[cfg(not(windows))]
    let node_env: Vec<(String, String)> = Vec::new();
    let node_cfg: ConfigValue = json!({
        "node": node_bin,
        "environment": node_env,
    });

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
        .register_local_contract::<rsi_process::ProcessContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_process::DuplexProcessContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_sandbox::SandboxContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::NodeRuntimeContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::ToolCatalogProviderContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginHttpIngressContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginWebModulesContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginToolReceiptReaderContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::RequestToolSourceContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::DeepSeekFieldSourceContract>()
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
            Arc::new(StubResidentDeps { epoch, endpoint_id }),
        )
        .unwrap();
    builder
        .register_linked(
            "rsi.process",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(rsi_process_local::ProcessLocalFactory),
        )
        .unwrap();
    builder
        .register_linked(
            "rsi.sandbox",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(rsi_sandbox_local::SandboxLocalFactory::default()),
        )
        .unwrap();
    builder
        .register_linked(
            "rsi.tools",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(rsi_tools::ToolsFactory),
        )
        .unwrap();
    builder
        .register_linked(
            "node.deps",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(rsi_plugin_host::NodeRuntimeFactory),
        )
        .unwrap();
    builder
        .register_linked(
            rsi_plugin_host::PLUGIN_HOST_ID,
            "1",
            UpdateMode::Replayable,
            Arc::new(rsi_plugin_host::PluginHostFactory::with_packages(
                state,
                data.join("packages"),
            )),
        )
        .unwrap();
    let addons = rsi_serve::service_addons(paths).unwrap();
    addons
        .register_into(&mut builder, AddonScope::Service)
        .unwrap();

    // Start with `ext.live` process enabled, but `enabled_web_modules` initially empty!
    let base_entries = || {
        vec![
            ProfileEntry::new("owner", "rsi.service.owner", ConfigValue::Null),
            ProfileEntry::new("deps", "stub.deps", ConfigValue::Null),
            ProfileEntry::new("process", "rsi.process", ConfigValue::Null),
            ProfileEntry::new("sandbox", "rsi.sandbox", json!({})),
            ProfileEntry::new("tools", "rsi.tools", ConfigValue::Null),
            ProfileEntry::new("node", "node.deps", node_cfg.clone()),
        ]
    };
    let mut initial_entries = base_entries();
    initial_entries.push(ProfileEntry::new(
        "plugin-host",
        rsi_plugin_host::PLUGIN_HOST_ID,
        serde_json::from_value(json!({
            "host_id": "default",
            "enabled_bundles": ["ext.live"],
            "enabled_web_modules": []
        }))
        .unwrap(),
    ));

    let mut updated_entries = base_entries();
    updated_entries.push(ProfileEntry::new(
        "plugin-host",
        rsi_plugin_host::PLUGIN_HOST_ID,
        serde_json::from_value(json!({
            "host_id": "default",
            "enabled_bundles": ["ext.live"],
            "enabled_web_modules": [{
                "package": "ext.live",
                "export": "web",
                "abi": "rsi-esm-v1",
                "entry": "index.js",
                "styles": ["style.css"]
            }]
        }))
        .unwrap(),
    ));

    let host = builder.build().unwrap();
    let updated_input = host
        .profile_input(rsi_host::ProfileProgram::from_profile(Profile::new(
            updated_entries,
        )))
        .unwrap();
    let running = host.start(Profile::new(initial_entries)).await.unwrap();
    assert!(
        running.profile_status().diagnostic().is_none(),
        "unexpected profile diagnostic: {:?}",
        running.profile_status()
    );
    let owner = sh_paths.read_metadata().unwrap().unwrap();

    // 1. API-only Serve (`Command::Serve` with `assets: None`) forwards `/plugins-http/default/hook/ping` to real Node process!
    let reserve_sock = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let free_port = reserve_sock.local_addr().unwrap().port();
    drop(reserve_sock);
    let bind_addr: std::net::SocketAddr = ([127, 0, 0, 1], free_port).into();
    let (api_only_stream, api_only_reply) = rsi_serve::request_listener(
        &owner,
        Command::Serve {
            config: rsi_api_http::HttpConfig {
                bind: bind_addr,
                public_origin: format!("http://127.0.0.1:{free_port}"),
                tls: None,
                allow_loopback_http: true,
            },
            assets: None,
        },
    )
    .await
    .unwrap();
    let Reply::Ready {
        address: api_addr, ..
    } = api_only_reply
    else {
        panic!("expected Ready for API-only listener, got {api_only_reply:?}");
    };
    let mut sock = tokio::net::TcpStream::connect(api_addr).await.unwrap();
    sock.write_all(
        format!(
            "POST /plugins-http/default/hook/ping HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            api_addr.port()
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut raw_http = Vec::new();
    sock.read_to_end(&mut raw_http).await.unwrap();
    let http_str = String::from_utf8_lossy(&raw_http);
    assert!(
        http_str.starts_with("HTTP/1.1 200") && http_str.contains(r#""path":"/ping""#),
        "API-only Serve must forward PublicWebhook /plugins-http to real Node host, got: {http_str}"
    );

    // Non-PublicWebhook `/plugins-http` route without credentials still fails closed with 401!
    let mut unauth_sock = tokio::net::TcpStream::connect(api_addr).await.unwrap();
    unauth_sock
        .write_all(
            format!(
                "POST /plugins-http/default/private/ping HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
                api_addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut unauth_raw = Vec::new();
    unauth_sock.read_to_end(&mut unauth_raw).await.unwrap();
    let unauth_str = String::from_utf8_lossy(&unauth_raw);
    assert!(
        unauth_str.starts_with("HTTP/1.1 401"),
        "non-PublicWebhook /plugins-http route must require device auth, got: {unauth_str}"
    );
    drop(api_only_stream);

    // 2. Installed `web` package Serve (`assets: Package { web }`) + live `Command::Refresh` after enabling `ext.live` web module!
    let (web_stream, web_reply) = rsi_serve::request_listener(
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
    .unwrap();
    let Reply::Ready {
        address: web_addr,
        ticket: Some(launch_ticket),
        ..
    } = web_reply
    else {
        panic!("expected Ready with ticket for packaged web listener, got {web_reply:?}");
    };

    // Exchange `launch_ticket` at `/api/v2/browser-bootstrap` for an authenticated `Cookie`!
    let mut boot_sock = tokio::net::TcpStream::connect(web_addr).await.unwrap();
    boot_sock
        .write_all(
            format!(
                "POST /api/v2/browser-bootstrap HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nx-rsi-csrf: 1\r\nx-rsi-launch-ticket: {launch_ticket}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                web_addr.port(),
                web_addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut boot_raw = Vec::new();
    boot_sock.read_to_end(&mut boot_raw).await.unwrap();
    let boot_str = String::from_utf8_lossy(&boot_raw);
    assert!(
        boot_str.starts_with("HTTP/1.1 200"),
        "browser-bootstrap failed: {boot_str}"
    );
    let cookie = boot_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("set-cookie")
                .then(|| v.trim().split(';').next().unwrap().to_owned())
        })
        .expect("set-cookie header");

    async fn fetch_get(addr: std::net::SocketAddr, path: &str, cookie: &str) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: {cookie}\r\nSec-Fetch-Site: same-origin\r\nConnection: close\r\n\r\n",
                addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    let doc_before = fetch_get(web_addr, "/document/", &cookie).await;
    assert!(
        doc_before.starts_with("HTTP/1.1 200")
            && doc_before.contains(r#""reload_required":false"#)
            && !doc_before.contains("ext.live"),
        "fresh boot without enabled_web_modules should not list ext.live: {doc_before}"
    );

    // Reapply profile enabling `ext.live` web module, then send `Command::Refresh`!
    let updater = running.updater();
    let update_ticket = updater
        .submit(updater.input_revision(), updated_input)
        .unwrap();
    let reload_out = update_ticket.wait().await.unwrap();
    assert!(matches!(reload_out, rsi_host::ReloadOutcome::Applied(_)));

    let (_, refresh_reply) = rsi_serve::request_listener(
        &owner,
        Command::Refresh {
            package: "ext.live".into(),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(
            refresh_reply,
            Reply::Refreshed {
                restart_required: false
            }
        ),
        "expected Refreshed {{ restart_required: false }}, got {refresh_reply:?}"
    );

    let doc_after = fetch_get(web_addr, "/document/", &cookie).await;
    assert!(
        doc_after.starts_with("HTTP/1.1 200")
            && doc_after.contains("ext.live")
            && doc_after.contains(r#""reload_required":false"#),
        "after Command::Refresh, /document/ must serve ext.live in WebModuleGraph with reload_required=false: {doc_after}"
    );

    // Verify legacy `rsi-web-assets-api` v4 caller is rejected with `protocol_mismatch` (409)!
    let mut desc_sock = tokio::net::TcpStream::connect(web_addr).await.unwrap();
    desc_sock
        .write_all(
            format!(
                "POST /api/v2/rsi-api-protocol/6/connection/describe/1/read HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nCookie: {cookie}\r\nx-rsi-csrf: 1\r\nx-rsi-wire-version: 2\r\nContent-Type: application/json\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{{\"wire_version\":2}}",
                web_addr.port(),
                web_addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut desc_raw = Vec::new();
    desc_sock.read_to_end(&mut desc_raw).await.unwrap();
    let desc_body = String::from_utf8_lossy(&desc_raw);
    let epoch_json: serde_json::Value =
        serde_json::from_str(desc_body.split_once("\r\n\r\n").unwrap().1).unwrap();
    let host_epoch_hex = epoch_json["host_epoch"].as_str().unwrap();

    let v4_body = br#"{"application":"0123456789abcdef0123456789abcdef","revision":"0000000000000000000000000000000000000000000000000000000000000000","accept":false}"#;
    let mut v4_sock = tokio::net::TcpStream::connect(web_addr).await.unwrap();
    v4_sock
        .write_all(
            format!(
                "POST /api/v2/rsi-web-assets-api/4/web-assets/commit-modules/1/mutation HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nCookie: {cookie}\r\nx-rsi-csrf: 1\r\nx-rsi-wire-version: 2\r\nx-rsi-host-epoch: {host_epoch_hex}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                web_addr.port(),
                web_addr.port(),
                v4_body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    v4_sock.write_all(v4_body).await.unwrap();
    let mut v4_raw = Vec::new();
    v4_sock.read_to_end(&mut v4_raw).await.unwrap();
    let v4_str = String::from_utf8_lossy(&v4_raw);
    assert!(
        v4_str.contains("protocol_mismatch"),
        "legacy rsi-web-assets-api v4 caller must receive protocol_mismatch, got: {v4_str}"
    );

    drop(web_stream);
    let _ = rsi_serve::request_listener(&owner, Command::Stop {}).await;
    assert!(running.shutdown().await.is_clean());
}
