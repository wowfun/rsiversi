//! Self-contained acceptance of installed external extension packages through the standard composition and preset loader.
#![allow(clippy::too_many_lines)]
use rsi_agent_composition_protocol::AgentCompositionContract;
use rsi_agent_presets::AgentPresetId;
use rsi_host::{HostPaths, Profile, ProfileProgram};
use rsi_packages::{
    Export, ExportKind, FileRecord, InstallSource, Interface, Manifest, PayloadPath,
    ProcessArgument, ProcessExtension, Provenance,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, path::PathBuf};

const MINIMAL_HOST_SOURCE: &[u8] =
    include_bytes!("../../../crates/rsi-agent/executor/tests/fixtures/minimal-plugin-host.mjs");

fn pack_runtime_tree(filename: &str, content: &[u8]) -> (Vec<u8>, String) {
    let content_digest = format!("{:x}", Sha256::digest(content));
    let header_json = serde_json::to_vec(&json!({
        "format": 1,
        "files": [{
            "path": filename,
            "bytes": content.len(),
            "digest": content_digest,
            "executable": false,
        }],
    }))
    .unwrap();
    let header_len = u32::try_from(header_json.len()).unwrap();
    let mut tree = Vec::with_capacity(12 + header_json.len() + content.len());
    tree.extend_from_slice(b"RSITREE1");
    tree.extend_from_slice(&header_len.to_le_bytes());
    tree.extend_from_slice(&header_json);
    let index_digest = format!("{:x}", Sha256::digest(&tree));
    tree.extend_from_slice(content);
    (tree, index_digest)
}

#[tokio::test]
#[ignore = "requires explicit Node executable via RSI_EXTENSION_NODE"]
#[allow(clippy::too_many_lines)]
async fn installed_extension_package_activates_with_leases_and_seeded_generations() {
    let node =
        PathBuf::from(std::env::var("RSI_EXTENSION_NODE").expect("explicit Node executable path"));
    let root = tempfile::tempdir().unwrap();
    let paths = HostPaths::new(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("state"),
        root.path().join("cache"),
        root.path().join("tmp"),
    )
    .unwrap();

    let pkg_src = root.path().join("pkg-minimal-ext");
    std::fs::create_dir_all(&pkg_src).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&pkg_src, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    let (tree_bytes, tree_index_digest) = pack_runtime_tree("host.mjs", MINIMAL_HOST_SOURCE);
    std::fs::write(pkg_src.join("runtime.tree"), &tree_bytes).unwrap();
    let tree_digest = format!("{:x}", Sha256::digest(&tree_bytes));

    let descriptor = ProcessExtension {
        format: 1,
        cwd: PayloadPath {
            package: None,
            payload: "runtime".into(),
            path: String::new(),
        },
        arguments: vec![
            ProcessArgument::Path {
                location: PayloadPath {
                    package: None,
                    payload: "runtime".into(),
                    path: "host.mjs".into(),
                },
            },
            ProcessArgument::Generation,
        ],
    };
    let descriptor_bytes = serde_json::to_vec(&descriptor).unwrap();
    std::fs::write(pkg_src.join("process.json"), &descriptor_bytes).unwrap();
    let descriptor_digest = format!("{:x}", Sha256::digest(&descriptor_bytes));

    let mut exports = BTreeMap::new();
    exports.insert(
        "runtime".into(),
        Export {
            kind: ExportKind::PayloadTree,
            path: "runtime.tree".into(),
            index_digest: Some(tree_index_digest),
        },
    );
    exports.insert(
        "process".into(),
        Export {
            kind: ExportKind::ProcessExtension,
            path: "process.json".into(),
            index_digest: None,
        },
    );
    let target = if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    let manifest = Manifest {
        format: 2,
        name: "ext-minimal-fixture".into(),
        version: "0.1.0".into(),
        target: target.into(),
            edition: None,
            capabilities: None,
        dependencies: vec![],
        files: vec![
            FileRecord {
                path: "process.json".into(),
                bytes: descriptor_bytes.len() as u64,
                digest: descriptor_digest,
                executable: false,
            },
            FileRecord {
                path: "runtime.tree".into(),
                bytes: tree_bytes.len() as u64,
                digest: tree_digest,
                executable: false,
            },
        ],
        exports,
        requires: vec![
            Interface {
                name: "rsi.extension.process".into(),
                version: 2,
            },
            Interface {
                name: "rsi.extension.transport".into(),
                version: 3,
            },
            Interface {
                name: "rsi.extension.agent".into(),
                version: 10,
            },
        ],
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();

    let store = rsi_packages::PackageStore::open(&paths.data().join("packages")).unwrap();
    let mut old_protocols = rsi_serve::supported_protocols();
    old_protocols
        .iter_mut()
        .find(|p| p.name == "rsi.extension.transport")
        .unwrap()
        .version = 2;
    assert!(
        manifest.admit_interfaces(&old_protocols).is_err(),
        "stale transport v2 must reject v3 package manifest"
    );

    let resolution = store
        .install(
            &[InstallSource {
                directory: pkg_src,
                manifest: manifest_bytes,
                provenance: Provenance::Local,
            }],
            &[],
            &rsi_serve::supported_protocols(),
            target,
        )
        .unwrap();
    let digest = resolution.packages["ext-minimal-fixture"].digest.clone();

    let environment: BTreeMap<_, _> = ["SystemRoot", "WINDIR", "TEMP", "TMP"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok().map(|value| (name, value)))
        .collect();
    let process_config = json!({
        "package": "ext-minimal-fixture",
        "digest": digest,
        "export": "process",
        "program": node,
        "environment": environment,
    });
    let preset_dir = paths.config().join("agent-presets/ext-fixture");
    std::fs::create_dir_all(&preset_dir).unwrap();
    let document = toml::to_string(&json!({
        "format": 1,
        "steps": [
            {"kind": "plugin", "id": "context", "plugin": "rsi.agent.context.default"},
            {
                "kind": "group",
                "id": "runtime",
                "isolation": {"local": ["rsi.extension.connection"]},
                "nodes": [
                    {"kind": "plugin", "id": "process", "plugin": "rsi.extension.package", "config": process_config},
                    {"kind": "plugin", "id": "adapter", "plugin": "rsi.extension.agent"},
                ],
            },
        ],
    }))
    .unwrap();
    std::fs::write(preset_dir.join("agent.profile.toml"), document).unwrap();

    let host =
        rsi::StandardComposition::new(paths, BTreeMap::new(), None, rsi_app_catalog::metadata())
            .build()
            .unwrap()
            .start_program(ProfileProgram::from_profile(Profile::default()))
            .await
            .unwrap();

    let service = host.lookup_local::<AgentCompositionContract>().unwrap();
    let preset_id = AgentPresetId::new("ext-fixture").unwrap();
    let pin = service.pin(&preset_id, None).await.unwrap();
    let names: Vec<_> = pin
        .tools()
        .definitions()
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    assert_eq!(names, ["ext_note_write"]);

    let seed =
        rsi_agent_composition_protocol::AgentGenerationSeed::new(pin.domains().baseline().to_vec())
            .unwrap();
    let restored = service.pin(&preset_id, Some(&seed)).await.unwrap();
    assert_eq!(restored.tools().definitions().len(), 1);

    store.uninstall(&["ext-minimal-fixture".into()]).unwrap();
    assert!(store.collect().unwrap().is_empty());

    drop((restored, pin, service));
    assert!(host.shutdown().await.is_clean());
    assert_eq!(store.collect().unwrap(), vec![digest]);
}
