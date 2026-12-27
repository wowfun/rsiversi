#![cfg(any(unix, windows))]
#![allow(
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::needless_raw_string_hashes
)]

use async_trait::async_trait;
use rsi::{
    AddonScope,
    application_services::{
        LocalBrowserAdministration, LocalBrowserAdministrationContract, LocalBrowserCredential,
    },
};
use rsi_api::ApiRegistry;
use rsi_api_protocol::{
    API_WIRE_VERSION, ApiDispatchContract, AuthenticatedDevice, ConnectionDescription,
    ConnectionDescriptionContract, DeviceAuthentication, DeviceAuthenticationContract, DeviceId,
    EndpointId, HostEpoch, HostGenerationContract, ProtocolDescriptor,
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
        Ok(AuthenticatedDevice::new(
            self.device.clone(),
            CancellationToken::new(),
        ))
    }
}

#[derive(Debug)]
struct StubBrowserAdmin {
    device: DeviceId,
}

#[async_trait]
impl LocalBrowserAdministration for StubBrowserAdmin {
    async fn launch(&self) -> rsi_api_protocol::Result<LocalBrowserCredential> {
        Ok(LocalBrowserCredential {
            id: self.device.clone(),
            token: Arc::new(SecretValue::new("a".repeat(64)).unwrap()),
        })
    }
}

#[derive(Debug)]
struct StubBrowserOwner {
    device: DeviceId,
}

#[async_trait]
impl rsi_api_http::BrowserOwner for StubBrowserOwner {
    async fn owner_id(&self) -> rsi_api_protocol::Result<DeviceId> {
        Ok(self.device.clone())
    }
}

#[derive(Debug)]
struct StubSessionTurnIngress;

#[async_trait]
impl rsi_session_protocol::SessionTurnIngress for StubSessionTurnIngress {
    async fn submit_ingress_turn(
        &self,
        origin: rsi_api_protocol::CallOrigin,
        policy: &rsi_session_protocol::IngressTurnPolicy,
        submission: rsi_session_protocol::IngressTurnSubmission,
    ) -> rsi_session_protocol::Result<rsi_agent_turn_protocol::MessageReceipt> {
        if !matches!(origin, rsi_api_protocol::CallOrigin::Ingress(_))
            || origin.is_revoked()
            || !policy.allowed_workspaces.contains(&submission.workspace)
        {
            return Err(rsi_session_protocol::SessionError::Api(
                rsi_api_protocol::ApiError::Unauthorized,
            ));
        }
        Ok(rsi_agent_turn_protocol::MessageReceipt {
            session_id: submission.session_id,
            message_id: submission.message_id,
            accepted_control_seq: 1,
            observed_fact_seq: 0,
            state: rsi_agent_turn_protocol::MessageState::Pending,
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
        let owner: Arc<dyn rsi_api_http::BrowserOwner> = Arc::new(StubBrowserOwner {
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
        let s5 = plan
            .context()
            .provide_local::<rsi_api_http::BrowserOwnerContract>(owner)
            .ok();
        let s6 = plan
            .context()
            .provide_local::<rsi_session_protocol::SessionTurnIngressContract>(Arc::new(
                StubSessionTurnIngress,
            ))
            .ok();
        plan.defer(
            "drop stub resident supplies",
            Box::new(move || {
                Box::pin(async move {
                    drop((s1, s2, s3, s4, s5, s6));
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

fn install_old_web_package(paths: &HostPaths, scratch: &Path, required: Interface) {
    let pkg_src = scratch.join(format!("legacy-{}", required.name));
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
        edition: None,
        capabilities: None,
        dependencies: vec![],
        files,
        exports,
        requires: vec![required.clone()],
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
            &[required],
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
        rsi_files_native_fs::create_absolute_directory_no_follow(d).unwrap();
    }
    let paths = HostPaths::new(config, data, state, cache, scratch).unwrap();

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
    let mut owner_meta = HostOwnerMetadata::current(
        HostOwnerMode::Daemon,
        "a".repeat(64),
        epoch.clone(),
        endpoint_id.clone(),
        Some(sh_paths.socket().to_path_buf()),
    )
    .unwrap();
    owner_lease.publish(&mut owner_meta).unwrap();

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
        .register_local_contract::<rsi_api_http::BrowserOwnerContract>()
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

    let package_bytes = || {
        let mut folders = vec![paths.data().join("packages")];
        let mut bytes = BTreeMap::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    folders.push(entry.path());
                } else {
                    bytes.insert(entry.path(), std::fs::read(entry.path()).unwrap());
                }
            }
        }
        bytes
    };
    for (name, version) in [("rsi-web-assets-api", 4), ("rsi-session-api", 81)] {
        install_old_web_package(
            &paths,
            temp.path(),
            Interface {
                name: name.into(),
                version,
            },
        );
        let before = package_bytes();
        let error = rsi_serve::request_listener(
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
        assert!(error.contains("reinstall the web package"), "{error}");
        assert!(error.contains(&format!("{name} v{version}")), "{error}");
        assert_eq!(package_bytes(), before);
    }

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

    let current = rsi_desktop_bridge::protocol_descriptor();
    let previous = ProtocolDescriptor {
        name: current.name.clone(),
        version: current.version - 1,
    };
    let latest = temp.path().join("bundle-current");
    let previous_bundle = temp.path().join("bundle-previous");
    let receiptless = temp.path().join("receiptless-previous");
    write_web_bundle_dir(&latest, current.version);
    write_web_bundle_dir(&previous_bundle, previous.version);
    std::fs::create_dir_all(&receiptless).unwrap();
    std::fs::write(
        receiptless.join("index.html"),
        format!(r#"<!doctype html><html><head><meta name="rsi-desktop-bridge" content="{}/{}"></head><body></body></html>"#, previous.name, previous.version),
    )
    .unwrap();
    for (path, desktop_bridge, diagnostic) in [
        (latest.clone(), previous.clone(), "Reinstall or update"),
        (
            previous_bundle,
            current.clone(),
            "Update the Web or Desktop package",
        ),
        (
            receiptless,
            current.clone(),
            "Update the Web or Desktop package",
        ),
    ] {
        let error = rsi_serve::request_listener(
            &owner,
            Command::Desktop {
                assets: Assets::Directory { path },
                desktop_bridge,
            },
        )
        .await
        .unwrap_err();
        assert!(error.contains(diagnostic), "got {error}");
        for bridge in [&current, &previous] {
            assert!(
                error.contains(&format!("{} v{}", bridge.name, bridge.version)),
                "got {error}"
            );
        }
    }
    let (stream, ready) = rsi_serve::request_listener(
        &owner,
        Command::Desktop {
            assets: Assets::Directory { path: latest },
            desktop_bridge: current,
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(ready, Reply::Ready { .. }),
        "expected Ready, got {ready:?}"
    );
    drop(stream);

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
        edition: None,
        capabilities: None,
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
  if (method === 'plugin_host.release_view') {
    send({ kind: 'reply', id, result: { status: 'ok', value: { ok: true } } });
    return;
  }
  if (method === 'extension.ping' || method === 'extension.close') {
    send({ kind: 'reply', id, result: { status: 'ok', value: null } });
    if (method === 'extension.close') process.exit(0);
    return;
  }
  if (method === 'plugin_host.activate') {
    send({
      kind: 'reply',
      id,
      result: {
        status: 'ok',
        value: {
          routes: { hook: 'public_webhook' },
          authenticated_prefixes: ['/custom-panel'],
        },
      },
    });
    return;
  }
  if (method === 'plugin_host.http_request') {
    const out = Buffer.from(JSON.stringify({
      ok: true,
      plugin: payload.plugin,
      path: payload.path,
      headers: payload.headers,
    })).toString('base64');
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
        edition: None,
        capabilities: None,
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
        rsi_files_native_fs::create_absolute_directory_no_follow(d).unwrap();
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
    let mut owner_meta = HostOwnerMetadata::current(
        HostOwnerMode::Daemon,
        "b".repeat(64),
        epoch.clone(),
        endpoint_id.clone(),
        Some(sh_paths.socket().to_path_buf()),
    )
    .unwrap();
    owner_lease.publish(&mut owner_meta).unwrap();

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
        .register_local_contract::<rsi_api_http::BrowserOwnerContract>()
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
        .register_local_event::<rsi_plugin_host::PluginWebModulesChanged>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginHostRuntimeContract>()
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
        .register_local_contract::<rsi_session_protocol::SessionTurnIngressContract>()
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
            "runtime": {
                "package": "ext.live",
                "process_export": "extension",
                "process_config": {
                    "internal_secret": "never-sent-to-browser"
                }
            },
            "admitted_public_routes": [{
                "slug": "hook",
                "grant": {
                    "ingress_id": "hook-live",
                    "allowed_workspaces": ["/ws-live"],
                    "max_turns_per_hour": 16
                }
            }],
            "admitted_authenticated_prefixes": ["/custom-panel"]
        }))
        .unwrap(),
    ));

    let mut updated_entries = base_entries();
    updated_entries.push(ProfileEntry::new(
        "plugin-host",
        rsi_plugin_host::PLUGIN_HOST_ID,
        serde_json::from_value(json!({
            "host_id": "default",
            "runtime": {
                "package": "ext.live",
                "process_export": "extension",
                "process_config": {
                    "internal_secret": "never-sent-to-browser"
                },
                "web_export": {
                    "export": "web",
                    "entry": "index.js",
                    "styles": ["style.css"],
                    "web_public_config": {
                        "public_marker": "browser-safe-config"
                    }
                }
            },
            "admitted_public_routes": [{
                "slug": "hook",
                "grant": {
                    "ingress_id": "hook-live",
                    "allowed_workspaces": ["/ws-live"],
                    "max_turns_per_hour": 16
                }
            }],
            "admitted_authenticated_prefixes": ["/custom-panel"]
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
    // A status query forces a refresh. Read the first response before requesting one.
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
            "POST /plugins-http/default/hook/ping HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: rsi_session=must-be-stripped\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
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
        http_str.starts_with("HTTP/1.1 200")
            && http_str.contains(r#""path":"/ping""#)
            && !http_str.contains("must-be-stripped"),
        "API-only Serve must forward PublicWebhook /plugins-http AND strip Cookie in Rust, got: {http_str}"
    );
    let status = running.profile_status();
    assert!(
        status.diagnostic().is_none(),
        "unexpected profile diagnostic: {status:?}"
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

    // Headless runtime (web_export == None) MUST NOT relax browser inline-style CSP on `/` or `/document/`!
    let root_page = fetch_get(web_addr, "/", &cookie).await;
    assert!(
        root_page.starts_with("HTTP/1.1 200")
            && root_page.contains("style-src 'self'")
            && !root_page.contains("unsafe-inline")
            && root_page.contains("script-src 'self' 'wasm-unsafe-eval'"),
        "headless external runtime without web_export must keep strict style-src 'self' on /: {root_page}"
    );
    let doc_before = fetch_get(web_addr, "/document/", &cookie).await;
    assert!(
        doc_before.starts_with("HTTP/1.1 200")
            && doc_before.contains("style-src 'self'")
            && !doc_before.contains("unsafe-inline")
            && doc_before.contains("script-src 'self' 'wasm-unsafe-eval'")
            && doc_before.contains(r#""reload_required":false"#)
            && !doc_before.contains("ext.live"),
        "fresh boot without web_export must keep strict CSP and not list ext.live: {doc_before}"
    );

    // Reapply profile enabling `ext.live` web module!
    // `PluginWebModulesChanged` immediately reconfigures `/` CSP even BEFORE `Command::Refresh`.
    let updater = running.updater();
    let update_ticket = updater
        .submit(updater.input_revision(), updated_input)
        .unwrap();
    let reload_out = update_ticket.wait().await.unwrap();
    assert!(matches!(reload_out, rsi_host::ReloadOutcome::Applied(_)));

    let root_immediate = fetch_get(web_addr, "/", &cookie).await;
    assert!(
        root_immediate.starts_with("HTTP/1.1 200")
            && root_immediate.contains("style-src-elem 'self' 'unsafe-inline'")
            && root_immediate.contains("script-src 'self' 'wasm-unsafe-eval'"),
        "PluginWebModulesChanged must synchronize / CSP immediately on profile reload without waiting for Command::Refresh: {root_immediate}"
    );

    // Explicit `Command::Refresh` converges `/document/` cleanly (whether or not the reactive
    // background refresh already won the race), and a subsequent refresh reports `restart_required: false`.
    let (_, refresh_reply) = rsi_serve::request_listener(
        &owner,
        Command::Refresh {
            package: "ext.live".into(),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(refresh_reply, Reply::Refreshed { .. }),
        "expected Refreshed reply, got {refresh_reply:?}"
    );

    let (_, refresh_again) = rsi_serve::request_listener(
        &owner,
        Command::Refresh {
            package: "ext.live".into(),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(
            refresh_again,
            Reply::Refreshed {
                restart_required: false
            }
        ),
        "expected Refreshed {{ restart_required: false }} when CSP is unchanged, got {refresh_again:?}"
    );

    // Enabling `web_export` transitions BOTH `/` and `/document/` to host-owned TrustedExtensionApplication CSP!
    let root_after = fetch_get(web_addr, "/", &cookie).await;
    assert!(
        root_after.starts_with("HTTP/1.1 200")
            && root_after.contains("style-src-elem 'self' 'unsafe-inline'")
            && root_after.contains("script-src 'self' 'wasm-unsafe-eval'"),
        "after enabling web_export, / must grant TrustedExtensionApplication style CSP without relaxing script-src: {root_after}"
    );
    let doc_after = fetch_get(web_addr, "/document/", &cookie).await;
    assert!(
        doc_after.starts_with("HTTP/1.1 200")
            && doc_after.contains("style-src-elem 'self' 'unsafe-inline'")
            && doc_after.contains("script-src 'self' 'wasm-unsafe-eval'")
            && doc_after.contains("ext.live")
            && doc_after.contains("browser-safe-config")
            && !doc_after.contains("never-sent-to-browser")
            && doc_after.contains(r#""reload_required":false"#),
        "after Command::Refresh, /document/ must serve ext.live + TrustedExtensionApplication CSP + web_public_config without leaking process_config: {doc_after}"
    );

    // Verify operator-admitted extra authenticated prefix (`/custom-panel/status`) requires auth (401 unauth, 200 owner)!
    let mut unauth_pfx = tokio::net::TcpStream::connect(web_addr).await.unwrap();
    unauth_pfx
        .write_all(
            format!(
                "GET /custom-panel/status HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
                web_addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut unauth_pfx_raw = Vec::new();
    unauth_pfx.read_to_end(&mut unauth_pfx_raw).await.unwrap();
    let unauth_pfx_str = String::from_utf8_lossy(&unauth_pfx_raw);
    assert!(
        unauth_pfx_str.starts_with("HTTP/1.1 401") || unauth_pfx_str.starts_with("HTTP/1.1 403"),
        "admitted extra authenticated prefix must reject unauthenticated requests, got: {unauth_pfx_str}"
    );
    let auth_pfx = fetch_get(web_addr, "/custom-panel/status", &cookie).await;
    assert!(
        auth_pfx.starts_with("HTTP/1.1 200")
            && auth_pfx.contains(r#""plugin":"/custom-panel""#)
            && auth_pfx.contains(r#""path":"/status""#),
        "admitted extra authenticated prefix must forward authenticated owner requests, got: {auth_pfx}"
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_profile_cold_start_has_zero_node_zero_routes_zero_plugin_bytes() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let temp = tempfile::Builder::new()
        .prefix("rsi-cold-zero-")
        .tempdir()
        .unwrap();
    let config = temp.path().join("cfg");
    let data = temp.path().join("dat");
    let state = temp.path().join("st");
    let cache = temp.path().join("cch");
    let scratch = temp.path().join("tmp");
    for d in [&config, &data, &state, &cache, &scratch] {
        rsi_files_native_fs::create_absolute_directory_no_follow(d).unwrap();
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
    let epoch = HostEpoch::from_bytes([11; 16]);
    let endpoint_id = EndpointId::from_bytes([12; 16]);
    let owner_lease = Arc::new(HostOwnerLease::try_acquire(sh_paths.clone()).unwrap());
    let mut owner_meta = HostOwnerMetadata::current(
        HostOwnerMode::Daemon,
        "c".repeat(64),
        epoch.clone(),
        endpoint_id.clone(),
        Some(sh_paths.socket().to_path_buf()),
    )
    .unwrap();
    owner_lease.publish(&mut owner_meta).unwrap();

    // Notice: we do NOT even register or start `node-runtime`!
    // Default unenabled `rsi.plugin.host` (`ConfigValue::Null`) MUST activate cleanly with 0 Node processes,
    // 0 plugin HTTP routes, strict `style-src 'self'`, and 0 browser plugin bytes!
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
        .register_local_contract::<rsi_api_http::BrowserOwnerContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginHttpIngressContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginWebModulesContract>()
        .unwrap();
    builder
        .register_local_event::<rsi_plugin_host::PluginWebModulesChanged>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginHostRuntimeContract>()
        .unwrap();
    builder
        .register_local_contract::<rsi_plugin_host::PluginToolReceiptReaderContract>()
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
            rsi_plugin_receipts::PLUGIN_RECEIPTS_ID,
            "1",
            UpdateMode::RestartRequired,
            Arc::new(rsi_plugin_receipts::PluginReceiptsFactory::new(&state)),
        )
        .unwrap();
    builder
        .register_linked(
            rsi_plugin_host::PLUGIN_HOST_ID,
            "1",
            UpdateMode::RestartRequired,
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

    let entries = vec![
        ProfileEntry::new("owner", "rsi.service.owner", ConfigValue::Null),
        ProfileEntry::new("deps", "stub.deps", ConfigValue::Null),
        ProfileEntry::new(
            "plugin-receipts",
            rsi_plugin_receipts::PLUGIN_RECEIPTS_ID,
            ConfigValue::Null,
        ),
        ProfileEntry::new(
            "plugin-host",
            rsi_plugin_host::PLUGIN_HOST_ID,
            ConfigValue::Null,
        ),
    ];

    let host = builder.build().unwrap();
    let running = host.start(Profile::new(entries)).await.unwrap();
    assert!(
        running.profile_status().diagnostic().is_none(),
        "default unenabled profile must start cleanly without node-runtime: {:?}",
        running.profile_status()
    );
    let owner = sh_paths.read_metadata().unwrap().unwrap();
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
        panic!("expected Ready with ticket, got {web_reply:?}");
    };

    // Exchange ticket for authenticated browser cookie.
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
    let cookie = boot_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("set-cookie")
                .then(|| v.trim().split(';').next().unwrap().to_owned())
        })
        .expect("set-cookie header");

    async fn get_http(addr: std::net::SocketAddr, path: &str, cookie: &str) -> String {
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

    // 1. Root `/` has strict `style-src 'self'` (ZERO unsafe-inline!) and ZERO plugin bytes!
    let root_resp = get_http(web_addr, "/", &cookie).await;
    assert!(
        root_resp.starts_with("HTTP/1.1 200")
            && root_resp.contains("style-src 'self'")
            && !root_resp.contains("unsafe-inline"),
        "default profile / must enforce strict style-src 'self': {root_resp}"
    );

    // 2. `/document/` has strict `style-src 'self'`, `trusted_inline_styles: false`, and `"modules":[]`!
    let doc_resp = get_http(web_addr, "/document/", &cookie).await;
    assert!(
        doc_resp.starts_with("HTTP/1.1 200")
            && doc_resp.contains("style-src 'self'")
            && !doc_resp.contains("unsafe-inline")
            && doc_resp.contains(r#""trusted_inline_styles":false"#)
            && doc_resp.contains(r#""modules":[]"#),
        "default profile /document/ must have 0 plugin modules and strict CSP: {doc_resp}"
    );

    // 3. `/plugins-http/default/hook/ping` returns 404 (0 active plugin HTTP routes)!
    let plugin_resp = get_http(web_addr, "/plugins-http/default/hook/ping", &cookie).await;
    assert!(
        plugin_resp.starts_with("HTTP/1.1 404"),
        "default profile must expose 0 plugin HTTP routes, got: {plugin_resp}"
    );

    drop(web_stream);
    let _ = rsi_serve::request_listener(&owner, Command::Stop {}).await;
    assert!(running.shutdown().await.is_clean());
}
