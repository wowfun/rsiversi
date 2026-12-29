#![allow(clippy::too_many_lines)]

use rsi_api_protocol::{ByteBudget, ProtocolDescriptor};
use rsi_packages::{
    Export, ExportKind, FileRecord, InstallSource, Interface, Manifest, PackageStore, Provenance,
};
use rsi_web_assets::{
    AssetError, EnabledWebModuleSpec, WebBootManifest, WebModuleAbi, WebModuleGraph,
    WorkbenchSource,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, path::Path, sync::Arc};

fn tree_file(data: &[u8]) -> tempfile::TempPath {
    let path = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    std::fs::write(&path, data).unwrap();
    path
}

fn pack_workbench_tree(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut entries = Vec::with_capacity(files.len());
    let mut payload = Vec::new();
    for &(path, bytes) in files {
        let digest = format!("{:x}", Sha256::digest(bytes));
        entries.push(json!({
            "path": path,
            "bytes": bytes.len(),
            "digest": digest,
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
    out.extend_from_slice(&payload);
    out
}

fn install_web_module_package(
    store: &PackageStore,
    scratch: &Path,
    name: &str,
    js_source: &[u8],
    css_source: Option<&[u8]>,
) -> String {
    let pkg_dir = scratch.join(format!("src-{name}"));
    std::fs::create_dir_all(pkg_dir.join("client")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&pkg_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(pkg_dir.join("client/index.js"), js_source).unwrap();
    let mut files = vec![FileRecord {
        path: "client/index.js".into(),
        bytes: js_source.len() as u64,
        digest: format!("{:x}", Sha256::digest(js_source)),
        executable: false,
    }];
    if let Some(css) = css_source {
        std::fs::write(pkg_dir.join("client/style.css"), css).unwrap();
        files.push(FileRecord {
            path: "client/style.css".into(),
            bytes: css.len() as u64,
            digest: format!("{:x}", Sha256::digest(css)),
            executable: false,
        });
    }
    let mut exports = BTreeMap::new();
    exports.insert(
        "client".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "client".into(),
            index_digest: None,
        },
    );
    let manifest = Manifest {
        format: 2,
        name: name.into(),
        version: "0.1.0".into(),
        target: "portable".into(),
        edition: None,
        capabilities: None,
        dependencies: vec![],
        files,
        exports,
        requires: vec![Interface {
            name: "rsi-web-assets-api".into(),
            version: 5,
        }],
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let resolution = store
        .install(
            &[InstallSource {
                directory: pkg_dir,
                manifest: manifest_bytes,
                provenance: Provenance::Local,
            }],
            &[],
            &[Interface {
                name: "rsi-web-assets-api".into(),
                version: 5,
            }],
            "portable",
        )
        .unwrap();
    resolution.packages[name].digest.clone()
}

async fn check_same_size_reuse(from_directory: bool) {
    use rsi_web_assets::{SharedAssetPool, WorkbenchSource};

    const SIZE: usize = 32 * 1024 + 1;
    let dir = tempfile::tempdir().unwrap();
    let files: Vec<_> = (0..9)
        .map(|i| {
            let mut bytes = vec![b'x'; SIZE];
            bytes[SIZE - 1] = b'0' + i;
            (format!("entry-{i}.js"), bytes)
        })
        .collect();
    let mut parts = vec![(
        "index.html",
        b"<html><head></head><body></body></html>".as_slice(),
    )];
    parts.extend(
        files
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
    );
    let tree = pack_workbench_tree(&parts);
    for (name, data) in parts {
        std::fs::write(dir.path().join(name), data).unwrap();
    }

    // Allow two rendered indexes, but no second copy of any script.
    let pool = SharedAssetPool::with_budget(ByteBudget::new(9 * SIZE + 16 * 1024).unwrap());
    let new_graph = || {
        Arc::new(
            WebModuleGraph::with_shared_pool(
                pool.clone(),
                ProtocolDescriptor {
                    name: "rsi.desktop.bridge".into(),
                    version: 10,
                },
            )
            .unwrap(),
        )
    };
    let first = new_graph();
    first
        .stage_workbench(WorkbenchSource::Directory(dir.path()), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    let second = new_graph();
    let tree = tree_file(&tree);
    let source = if from_directory {
        WorkbenchSource::Directory(dir.path())
    } else {
        WorkbenchSource::Archive(&tree)
    };
    second
        .stage_workbench(source, None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    let mut different = files[0].1.clone();
    different[SIZE - 1] = b'z';
    std::fs::write(dir.path().join(&files[0].0), different).unwrap();
    assert!(matches!(
        first.stage_workbench(WorkbenchSource::Directory(dir.path()), None, &[], false),
        Err(AssetError::Capacity)
    ));
    for (name, expected) in files {
        let path = format!("/document/{name}");
        let a = first.get_asset(&path).await.unwrap().unwrap().bytes;
        let b = second.get_asset(&path).await.unwrap().unwrap().bytes;
        assert_eq!(b.as_bytes(), expected);
        assert_eq!(a.as_bytes().as_ptr(), b.as_bytes().as_ptr());
    }
    drop((first, second));
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn same_size_directory_assets_reuse_every_matching_buffer() {
    check_same_size_reuse(true).await;
}

#[tokio::test]
async fn same_size_archive_assets_reuse_every_matching_buffer() {
    check_same_size_reuse(false).await;
}

#[tokio::test]
async fn wide_workbench_loads_distinct_sibling_files_and_preserves_lazy_sources() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("index.html"),
        b"<html><head></head></html>",
    )
    .unwrap();
    for n in 0..80 {
        let dir = root.path().join(format!("plugin-{n}"));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("view.js"), format!("export default {n}")).unwrap();
    }
    let dictionary = root.path().join("assets/kernel/i18n-zh.js");
    std::fs::create_dir_all(dictionary.parent().unwrap()).unwrap();
    std::fs::write(&dictionary, b"export default 'a'").unwrap();
    let chunks = root.path().join("assets/chunks");
    std::fs::create_dir_all(&chunks).unwrap();
    std::fs::write(chunks.join("view.js"), b"export default 'lazy'").unwrap();
    let graph = Arc::new(
        WebModuleGraph::with_budget(
            ByteBudget::new(32 * 1024).unwrap(),
            ProtocolDescriptor {
                name: "rsi.desktop.bridge".into(),
                version: 10,
            },
        )
        .unwrap(),
    );
    graph
        .stage_workbench(WorkbenchSource::Directory(root.path()), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    for n in 0..80 {
        let script = graph
            .get_asset(&format!("/document/plugin-{n}/view.js"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            script.bytes.as_bytes(),
            format!("export default {n}").as_bytes()
        );
    }
    let lazy = graph
        .get_asset("/document/assets/chunks/view.js")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lazy.bytes.as_bytes(), b"export default 'lazy'");
    std::fs::write(&dictionary, b"export default 'b'").unwrap();
    assert!(
        graph
            .get_asset("/document/assets/kernel/i18n-zh.js")
            .await
            .is_err(),
        "an unused language must still be read and checked on its first request"
    );
}

#[tokio::test]
async fn workbench_document_policy_stays_with_its_document() {
    use rsi_api_http::DocumentPolicy;

    let files: &[(&str, &[u8])] = &[
        ("index.html", b"<html><head></head><body></body></html>"),
        ("preview-local.html", b"preview"),
        ("preview-online.html", b"online"),
        ("plugin-sandbox.html", b"plugin"),
        ("main.js", b"export {};"),
    ];
    let tree = pack_workbench_tree(files);
    let dir = tempfile::tempdir().unwrap();
    for (name, data) in files {
        std::fs::write(dir.path().join(name), data).unwrap();
    }
    let tree = tree_file(&tree);
    for source in [
        WorkbenchSource::Archive(&tree),
        WorkbenchSource::Directory(dir.path()),
    ] {
        let graph = Arc::new(
            WebModuleGraph::with_budget(
                ByteBudget::new(32 * 1024).unwrap(),
                ProtocolDescriptor {
                    name: "rsi.desktop.bridge".into(),
                    version: 10,
                },
            )
            .unwrap(),
        );
        graph
            .stage_workbench(source, None, &[], true)
            .unwrap()
            .publish(None)
            .unwrap();
        let policy = async |path| graph.get_asset(path).await.unwrap().unwrap().policy;
        assert_eq!(
            policy("/document/preview-local.html").await,
            DocumentPolicy::SandboxLocalPreview
        );
        assert_eq!(
            policy("/document/preview-online.html").await,
            DocumentPolicy::SandboxHttps
        );
        assert_eq!(
            policy("/document/plugin-sandbox.html").await,
            DocumentPolicy::SandboxLocal
        );
        assert_eq!(policy("/document/main.js").await, DocumentPolicy::default());
        let DocumentPolicy::TrustedExtensionApplication { frame_paths, .. } =
            policy("/document/").await
        else {
            panic!("missing inline style policy");
        };
        assert!(frame_paths.iter().any(|path| path == "/download-worker.js"));
    }
}

#[tokio::test]
async fn module_graph_lease_failure_rollback_and_reload_fence() {
    let temp = tempfile::tempdir().unwrap();
    let store = PackageStore::open(&temp.path().join("packages")).unwrap();

    let enabled_digest = install_web_module_package(
        &store,
        temp.path(),
        "pkg.enabled",
        b"export function mount() { return 'enabled-v1'; }\n",
        Some(b".plugin-card { display: flex; }\n"),
    );
    let unenabled_digest = install_web_module_package(
        &store,
        temp.path(),
        "pkg.unenabled",
        b"throw new Error('must never be loaded');\n",
        None,
    );

    let workbench = pack_workbench_tree(&[
        (
            "index.html",
            b"<!doctype html><html><head><title>RSIversi</title></head><body><div id=\"root\"></div><script type=\"module\" src=\"/document/main.js\"></script></body></html>",
        ),
        ("main.js", b"console.log('owned workbench boot');\n"),
        ("workbench.css", b":root { color-scheme: light dark; }\n"),
    ]);

    let bridge = ProtocolDescriptor {
        name: "rsi.desktop.bridge".into(),
        version: 8,
    };
    let graph = Arc::new(
        WebModuleGraph::with_budget(ByteBudget::new(1024 * 1024).unwrap(), bridge).unwrap(),
    );

    // 1. Publish Gen 1 with ONLY `pkg.enabled` enabled in HostProfile.
    let spec_enabled = EnabledWebModuleSpec {
        package: "pkg.enabled".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec!["style.css".into()],
        config: Some(json!({"slot": "sidebar", "label": "<!--<script>雪</script>"})),
        pinned_digest: None,
    };
    let pub1 = graph
        .stage_workbench(
            WorkbenchSource::Archive(&tree_file(&workbench)),
            Some(&store),
            std::slice::from_ref(&spec_enabled),
            false,
        )
        .unwrap()
        .publish(None)
        .unwrap();
    assert!(!pub1.reload_required);

    // Installed-but-unenabled package has ZERO scripts in boot manifest and ZERO PackageLease pinned!
    let boot1 = graph.current().unwrap().boot_manifest().clone();
    assert_eq!(boot1.modules.len(), 1);
    let generation = graph.current().unwrap();
    let current = graph.acquire_current_lease().unwrap();
    assert!(std::ptr::eq(
        generation.boot_manifest(),
        current.boot_manifest()
    ));
    assert!(generation.has_module("pkg.enabled"));
    assert!(!generation.has_module("pkg.unenabled"));
    drop(current);
    drop(generation);
    assert_eq!(boot1.modules[0].id, "pkg.enabled");
    assert_eq!(boot1.modules[0].abi, WebModuleAbi::RsiEsmV1);
    store.uninstall(&["pkg.unenabled".into()]).unwrap();
    assert_eq!(
        store.collect().unwrap(),
        vec![unenabled_digest],
        "unenabled package must have zero active PackageLease"
    );

    // Verify rendered /document/ HTML embeds non-executing JSON boot tag, strict CSP, and O(1) cached retention.
    let html_asset = graph.document_html().unwrap();
    let retained_after_first = graph.retained_bytes();
    let html_asset_second = graph.document_html().unwrap();
    assert_eq!(
        graph.retained_bytes(),
        retained_after_first,
        "repeated GET /document/ renders must reuse the cached HttpAsset without ByteBudget churn"
    );
    assert_eq!(
        html_asset_second.bytes.as_bytes(),
        html_asset.bytes.as_bytes()
    );
    let html_str = std::str::from_utf8(html_asset.bytes.as_bytes()).unwrap();
    assert!(html_str.contains(r#"<script id="rsi-web-boot" type="application/json">"#));
    let json_body = html_str
        .split_once(r#"<script id="rsi-web-boot" type="application/json">"#)
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    let parsed_boot: WebBootManifest = serde_json::from_str(json_body).unwrap();
    assert!(!json_body.contains('<'));
    assert_eq!(parsed_boot.modules[0].config, spec_enabled.config);
    assert_eq!(parsed_boot.revision, pub1.revision);
    assert_eq!(parsed_boot.desktop_bridge.version, 8);
    let csp = html_asset
        .policy
        .content_security_policy("http://127.0.0.1:8787")
        .unwrap();
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("object-src 'none'"));

    // Acquire lease on Gen 1.
    let lease1 = graph.acquire_retained_lease(&pub1.revision).unwrap();

    // 2. Corrupt candidate (tampered workbench digest & oversized budget) rolls back cleanly, preserving Gen 1!
    let mut corrupt_tree = workbench.clone();
    let last_idx = corrupt_tree.len() - 1;
    corrupt_tree[last_idx] ^= 0xff;
    assert!(
        graph
            .stage_workbench(
                WorkbenchSource::Archive(&tree_file(&corrupt_tree)),
                Some(&store),
                std::slice::from_ref(&spec_enabled),
                false
            )
            .is_err()
    );
    assert_eq!(graph.current().unwrap().revision(), pub1.revision);
    assert!(
        graph
            .get_asset(&boot1.modules[0].entry_url)
            .await
            .unwrap()
            .is_some(),
        "Gen 1 must remain completely live after candidate failure"
    );

    // 3. Additive module (`pkg.addon` with `abi: "rsi-esm-v1"`) publishes without requiring reload (`reload_required == false`).
    let _addon_digest = install_web_module_package(
        &store,
        temp.path(),
        "pkg.addon",
        b"export function activate() {}\n",
        None,
    );
    let spec_addon = EnabledWebModuleSpec {
        package: "pkg.addon".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec![],
        config: None,
        pinned_digest: None,
    };
    let pub2 = graph
        .stage_workbench(
            WorkbenchSource::Archive(&tree_file(&workbench)),
            Some(&store),
            &[spec_enabled.clone(), spec_addon.clone()],
            false,
        )
        .unwrap()
        .publish(Some(&pub1.revision))
        .unwrap();
    assert!(
        !pub2.reload_required,
        "additive module activation must not require full page reload"
    );
    let boot2 = graph.current().unwrap().boot_manifest().clone();
    assert_eq!(
        boot1.core_sha256, boot2.core_sha256,
        "core_sha256 must stay unchanged across module-only publications"
    );
    let boot2_enabled = boot2
        .modules
        .iter()
        .find(|m| m.id == "pkg.enabled")
        .unwrap();
    assert!(Arc::ptr_eq(&boot1.modules[0], boot2_enabled));
    assert_eq!(
        boot1.modules[0].module_digest, boot2_enabled.module_digest,
        "unchanged module must keep identical content module_digest even when entry_url revision changes"
    );
    assert_eq!(
        boot1.modules[0].entry_sha256,
        format!(
            "{:x}",
            Sha256::digest(b"export function mount() { return 'enabled-v1'; }\n")
        ),
        "entry_sha256 must be pure content SHA-256 rather than an mtime stamp"
    );

    // P1-6 two-predecessor retention:
    // Tab A stays paused on Gen 1 (`lease1`), Tab B pauses on Gen 2 (`lease2`), and fast Tab C moves to Gen 3!
    let lease2 = graph.acquire_retained_lease(&pub2.revision).unwrap();
    let pub3 = graph
        .stage_workbench(
            WorkbenchSource::Archive(&tree_file(&workbench)),
            Some(&store),
            std::slice::from_ref(&spec_addon),
            false,
        )
        .unwrap()
        .publish(Some(&pub2.revision))
        .unwrap();
    assert!(
        !pub3.reload_required,
        "disabling a web_module hot-disposes in place without requiring full page reload"
    );
    let lease3 = graph.acquire_retained_lease(&pub3.revision).unwrap();
    assert!(
        graph.has_retained_revision(&pub1.revision)
            && graph.has_retained_revision(&pub2.revision)
            && graph.has_retained_revision(&pub3.revision),
        "current + 2 leased retiring generations must all remain retained simultaneously"
    );
    assert!(
        graph
            .get_asset(&boot1.modules[0].entry_url)
            .await
            .unwrap()
            .is_some()
            && graph
                .get_asset(&boot2.modules[1].entry_url)
                .await
                .unwrap()
                .is_some(),
        "both leased retiring generations must keep serving their versioned module URLs"
    );

    // While 2 retiring generations (`lease1` and `lease2`) AND `current` (`lease3`) are leased,
    // a 3rd leased retirement (Gen 4) is rejected with Capacity while keeping all 3 readable!
    let spec_cjs_cfg = EnabledWebModuleSpec {
        config: Some(json!({"fast": true})),
        ..spec_addon.clone()
    };
    let blocked_cand = graph
        .stage_workbench(
            WorkbenchSource::Archive(&tree_file(&workbench)),
            Some(&store),
            std::slice::from_ref(&spec_cjs_cfg),
            false,
        )
        .unwrap();
    assert!(matches!(
        blocked_cand.publish(Some(&pub3.revision)),
        Err(AssetError::RetiringGenerationsFull)
    ));
    assert_eq!(graph.current().unwrap().revision(), pub3.revision);

    // Dropping Tab A's lease (`lease1`) frees 1 retiring slot and fires `lease_released`!
    {
        let notify = graph.lease_released();
        let notified = notify.notified();
        tokio::pin!(notified);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut notified)
                .await
                .is_err()
        );
        drop(lease1);
        tokio::time::timeout(std::time::Duration::from_millis(200), notified)
            .await
            .expect("dropping the last lease on a retiring generation must notify lease_released waiters");
    }
    assert!(
        !graph.has_retained_revision(&pub1.revision),
        "unleased Gen 1 must no longer report retained"
    );

    // Now Gen 4 publishes cleanly while `lease2` (Gen 2) and `lease3` (Gen 3) occupy the 2 retiring slots!
    let pub4 = graph
        .stage_workbench(
            WorkbenchSource::Archive(&tree_file(&workbench)),
            Some(&store),
            std::slice::from_ref(&spec_cjs_cfg),
            false,
        )
        .unwrap()
        .publish(Some(&pub3.revision))
        .unwrap();
    assert!(!pub4.reload_required);

    // While `lease2` (Gen 2) is alive in `retiring`, `PackageStore::collect()` CANNOT reclaim `pkg.enabled`!
    store.uninstall(&["pkg.enabled".into()]).unwrap();
    assert!(
        store.collect().unwrap().is_empty(),
        "PackageStore GC must not collect pkg.enabled while Gen 2 lease is held in retiring"
    );
    drop(lease2);
    drop(lease3);
    assert_eq!(
        store.collect().unwrap(),
        vec![enabled_digest],
        "PackageStore GC must reclaim pkg.enabled once retiring ModuleGraphLease drops"
    );
}

#[tokio::test]
async fn leased_workbench_package_verifies_files_hashes_stylesheet_order_and_keeps_fresh_boot_reload_false()
 {
    let temp = tempfile::tempdir().unwrap();
    let store = PackageStore::open(&temp.path().join("packages")).unwrap();

    // Build and install a real `web` package with `ExportKind::PayloadTree` (`workbench` -> `content/workbench.tree` + `payload/workbench/...`).
    let web_src = temp.path().join("src-web");
    std::fs::create_dir_all(web_src.join("assets")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&web_src, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let workbench_tree = pack_workbench_tree(&[
        (
            "index.html",
            b"<!doctype html><html><head><title>RSIversi</title></head><body><div id=\"root\"></div><script type=\"module\" src=\"/document/assets/main.js\"></script></body></html>",
        ),
        ("assets/main.js", b"console.log('leased workbench');\n"),
        ("assets/workbench.css", b":root { color-scheme: light dark; }\n"),
    ]);
    let header_len = u32::from_le_bytes(workbench_tree[8..12].try_into().unwrap()) as usize;
    let index_digest = format!("{:x}", Sha256::digest(&workbench_tree[..12 + header_len]));
    std::fs::write(web_src.join("workbench.tree"), &workbench_tree).unwrap();
    std::fs::write(web_src.join("assets/index.html"), b"launcher").unwrap();

    let files = vec![
        FileRecord {
            path: "assets/index.html".into(),
            bytes: 8,
            digest: format!("{:x}", Sha256::digest(b"launcher")),
            executable: false,
        },
        FileRecord {
            path: "workbench.tree".into(),
            bytes: workbench_tree.len() as u64,
            digest: format!("{:x}", Sha256::digest(&workbench_tree)),
            executable: false,
        },
    ];
    let mut exports = BTreeMap::new();
    exports.insert(
        "web".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "assets".into(),
            index_digest: None,
        },
    );
    exports.insert(
        "workbench".into(),
        Export {
            kind: ExportKind::PayloadTree,
            path: "workbench.tree".into(),
            index_digest: Some(index_digest),
        },
    );
    let manifest = Manifest {
        format: 2,
        name: "web".into(),
        version: "0.1.0".into(),
        target: "portable".into(),
        edition: None,
        capabilities: None,
        dependencies: vec![],
        files,
        exports,
        requires: vec![Interface {
            name: "rsi-web-assets-api".into(),
            version: 5,
        }],
    };
    store
        .install(
            &[InstallSource {
                directory: web_src,
                manifest: serde_json::to_vec(&manifest).unwrap(),
                provenance: Provenance::Local,
            }],
            &[],
            &[Interface {
                name: "rsi-web-assets-api".into(),
                version: 5,
            }],
            "portable",
        )
        .unwrap();

    // Install a plugin with two stylesheets so we can verify CSS order changes generation revision!
    let dual_css_src = temp.path().join("src-dual-css");
    std::fs::create_dir_all(dual_css_src.join("client")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dual_css_src, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let js_src = b"export default 1;\n";
    let a_css = b".a { color: red; }\n";
    let b_css = b".b { color: blue; }\n";
    std::fs::write(dual_css_src.join("client/index.js"), js_src).unwrap();
    std::fs::write(dual_css_src.join("client/a.css"), a_css).unwrap();
    std::fs::write(dual_css_src.join("client/b.css"), b_css).unwrap();
    let mut mod_exports = BTreeMap::new();
    mod_exports.insert(
        "client".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "client".into(),
            index_digest: None,
        },
    );
    let mod_manifest = Manifest {
        format: 2,
        name: "pkg.styles".into(),
        version: "0.1.0".into(),
        target: "portable".into(),
        edition: None,
        capabilities: None,
        dependencies: vec![],
        files: vec![
            FileRecord {
                path: "client/index.js".into(),
                bytes: js_src.len() as u64,
                digest: format!("{:x}", Sha256::digest(js_src)),
                executable: false,
            },
            FileRecord {
                path: "client/a.css".into(),
                bytes: a_css.len() as u64,
                digest: format!("{:x}", Sha256::digest(a_css)),
                executable: false,
            },
            FileRecord {
                path: "client/b.css".into(),
                bytes: b_css.len() as u64,
                digest: format!("{:x}", Sha256::digest(b_css)),
                executable: false,
            },
        ],
        exports: mod_exports,
        requires: vec![Interface {
            name: "rsi-web-assets-api".into(),
            version: 5,
        }],
    };
    store
        .install(
            &[InstallSource {
                directory: dual_css_src,
                manifest: serde_json::to_vec(&mod_manifest).unwrap(),
                provenance: Provenance::Local,
            }],
            &[],
            &[Interface {
                name: "rsi-web-assets-api".into(),
                version: 5,
            }],
            "portable",
        )
        .unwrap();

    let web_lease = Arc::new(store.acquire("web").unwrap());
    let bridge = ProtocolDescriptor {
        name: "rsi.desktop.bridge".into(),
        version: 8,
    };
    let graph = Arc::new(
        WebModuleGraph::with_budget(ByteBudget::new(1024 * 1024).unwrap(), bridge.clone()).unwrap(),
    );

    let spec_ab = EnabledWebModuleSpec {
        package: "pkg.styles".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec!["a.css".into(), "b.css".into()],
        config: None,
        pinned_digest: None,
    };
    let pub_ab = graph
        .stage_workbench(
            WorkbenchSource::LeasedPackage(&web_lease),
            Some(&store),
            std::slice::from_ref(&spec_ab),
            false,
        )
        .unwrap()
        .publish(None)
        .unwrap();
    assert!(
        graph
            .get_asset("/document/assets/main.js")
            .await
            .unwrap()
            .is_some(),
        "LeasedPackage workbench must serve unpacked payload files directly"
    );

    // Reordering `[a.css, b.css]` -> `[b.css, a.css]` must produce a distinct revision with live hot-swap (`reload_required == false`),
    // while changing `trusted_inline_styles` sets `reload_required == true` on the transition and keeps `reload_required == false` on fresh `/document/` HTML!
    let spec_ba = EnabledWebModuleSpec {
        styles: vec!["b.css".into(), "a.css".into()],
        ..spec_ab
    };
    let first = graph.current().unwrap();
    let pub_ba = graph
        .stage_workbench(
            WorkbenchSource::LeasedPackage(&web_lease),
            Some(&store),
            std::slice::from_ref(&spec_ba),
            false,
        )
        .unwrap()
        .publish(Some(&pub_ab.revision))
        .unwrap();
    assert_ne!(
        pub_ab.revision, pub_ba.revision,
        "stylesheet cascade reorder must change generation revision"
    );
    assert!(!pub_ba.reload_required);
    let previous_index = graph
        .get_asset("/document/index.html")
        .await
        .unwrap()
        .unwrap();
    assert!(
        std::ptr::eq(first.core_sha256(), graph.current().unwrap().core_sha256()),
        "changing a module in the same workbench package must reuse its verified core"
    );
    let pub_policy = graph
        .stage_workbench(
            WorkbenchSource::LeasedPackage(&web_lease),
            Some(&store),
            std::slice::from_ref(&spec_ba),
            true,
        )
        .unwrap()
        .publish(Some(&pub_ba.revision))
        .unwrap();
    assert!(
        pub_policy.reload_required,
        "document CSP change (trusted_inline_styles) must set reload_required = true"
    );
    let current_index = graph
        .get_asset("/document/index.html")
        .await
        .unwrap()
        .unwrap();
    assert_ne!(current_index.policy, previous_index.policy);
    assert!(std::ptr::eq(
        current_index.bytes.as_bytes(),
        previous_index.bytes.as_bytes()
    ));
    let fresh_boot = graph.current().unwrap().boot_manifest().clone();
    assert!(
        !fresh_boot.reload_required,
        "freshly served HTML boot manifest must have reload_required = false to prevent infinite reload loops"
    );

    // Verify open directory workbench (`WorkbenchSource::Directory`) serves nested ES modules without RSITREE1!
    let open_dir = temp.path().join("open-document");
    std::fs::create_dir_all(open_dir.join("plugins")).unwrap();
    std::fs::write(
        open_dir.join("index.html"),
        b"<!doctype html><html><head></head><body><script type=\"module\" src=\"/document/main.js\"></script></body></html>",
    )
    .unwrap();
    std::fs::write(open_dir.join("main.js"), b"import './plugins/view.js';\n").unwrap();
    std::fs::write(
        open_dir.join("plugins/view.js"),
        b"export const ok = true;\n",
    )
    .unwrap();
    let chunks = open_dir.join("assets/chunks");
    std::fs::create_dir_all(&chunks).unwrap();
    for i in 0..24 {
        std::fs::write(
            chunks.join(format!("{i}.js")),
            format!("export default {i}"),
        )
        .unwrap();
    }
    let dir_graph = Arc::new(
        WebModuleGraph::with_budget(ByteBudget::new(1024 * 1024).unwrap(), bridge).unwrap(),
    );
    let pub_dir = dir_graph
        .stage_workbench(WorkbenchSource::Directory(&open_dir), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    assert!(!pub_dir.reload_required);
    for i in 0..24 {
        let chunk = dir_graph
            .get_asset(&format!("/document/assets/chunks/{i}.js"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            chunk.bytes.as_bytes(),
            format!("export default {i}").as_bytes()
        );
    }
    assert!(
        dir_graph
            .get_asset("/document/plugins/view.js")
            .await
            .unwrap()
            .is_some(),
        "WorkbenchSource::Directory must serve nested ES modules directly without RSITREE1"
    );
}

#[tokio::test]
async fn digest_addressed_lazy_chunks_survive_sibling_hotswap_and_staging_guards_preflight() {
    let temp = tempfile::tempdir().unwrap();
    let store = PackageStore::open(&temp.path().join("packages")).unwrap();

    // Install `pkg.alpha` with a lazy chunk `lazy.js` (`import('./lazy.js')`), and `pkg.beta` v1.
    let alpha_dir = temp.path().join("src-alpha");
    std::fs::create_dir_all(alpha_dir.join("client")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&alpha_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let alpha_entry = b"export async function openPanel() { return import('./lazy.js'); }\n";
    let alpha_lazy = b"export const panel = 'alpha-lazy-ok';\n";
    std::fs::write(alpha_dir.join("client/index.js"), alpha_entry).unwrap();
    std::fs::write(alpha_dir.join("client/lazy.js"), alpha_lazy).unwrap();
    let mut alpha_exports = BTreeMap::new();
    alpha_exports.insert(
        "client".into(),
        Export {
            kind: ExportKind::WebAssets,
            path: "client".into(),
            index_digest: None,
        },
    );
    let alpha_manifest = Manifest {
        format: 2,
        name: "pkg.alpha".into(),
        version: "0.1.0".into(),
        target: "portable".into(),
        edition: None,
        capabilities: None,
        dependencies: vec![],
        files: vec![
            FileRecord {
                path: "client/index.js".into(),
                bytes: alpha_entry.len() as u64,
                digest: format!("{:x}", Sha256::digest(alpha_entry)),
                executable: false,
            },
            FileRecord {
                path: "client/lazy.js".into(),
                bytes: alpha_lazy.len() as u64,
                digest: format!("{:x}", Sha256::digest(alpha_lazy)),
                executable: false,
            },
        ],
        exports: alpha_exports,
        requires: vec![Interface {
            name: "rsi-web-assets-api".into(),
            version: 5,
        }],
    };

    // Also install a `web` package whose `workbench` export uses `ExportKind::WebAssets` (R1).
    let web_dir = temp.path().join("src-web-assets");
    std::fs::create_dir_all(web_dir.join("assets")).unwrap();
    std::fs::create_dir_all(web_dir.join("workbench/plugins")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&web_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let wb_index = b"<!doctype html><html><head><title>WB</title></head><body><script type=\"module\" src=\"/document/main.js\"></script></body></html>";
    let wb_main = b"import './plugins/view.js';\n";
    let wb_view = b"export const view = 1;\n";
    let source_map = vec![b'M'; 128 * 1024];
    std::fs::write(web_dir.join("workbench/main.js.map"), &source_map).unwrap();
    std::fs::write(web_dir.join("assets/index.html"), b"launcher").unwrap();
    std::fs::write(web_dir.join("workbench/index.html"), wb_index).unwrap();
    std::fs::write(web_dir.join("workbench/main.js"), wb_main).unwrap();
    std::fs::write(web_dir.join("workbench/plugins/view.js"), wb_view).unwrap();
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
            kind: ExportKind::WebAssets,
            path: "workbench".into(),
            index_digest: None,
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
        files: vec![
            FileRecord {
                path: "assets/index.html".into(),
                bytes: 8,
                digest: format!("{:x}", Sha256::digest(b"launcher")),
                executable: false,
            },
            FileRecord {
                path: "workbench/index.html".into(),
                bytes: wb_index.len() as u64,
                digest: format!("{:x}", Sha256::digest(wb_index)),
                executable: false,
            },
            FileRecord {
                path: "workbench/main.js".into(),
                bytes: wb_main.len() as u64,
                digest: format!("{:x}", Sha256::digest(wb_main)),
                executable: false,
            },
            FileRecord {
                path: "workbench/main.js.map".into(),
                bytes: source_map.len() as u64,
                digest: format!("{:x}", Sha256::digest(&source_map)),
                executable: false,
            },
            FileRecord {
                path: "workbench/plugins/view.js".into(),
                bytes: wb_view.len() as u64,
                digest: format!("{:x}", Sha256::digest(wb_view)),
                executable: false,
            },
        ],
        exports: web_exports,
        requires: vec![Interface {
            name: "rsi-web-assets-api".into(),
            version: 5,
        }],
    };
    store
        .install(
            &[
                InstallSource {
                    directory: alpha_dir,
                    manifest: serde_json::to_vec(&alpha_manifest).unwrap(),
                    provenance: Provenance::Local,
                },
                InstallSource {
                    directory: web_dir,
                    manifest: serde_json::to_vec(&web_manifest).unwrap(),
                    provenance: Provenance::Local,
                },
            ],
            &[],
            &[Interface {
                name: "rsi-web-assets-api".into(),
                version: 5,
            }],
            "portable",
        )
        .unwrap();
    install_web_module_package(
        &store,
        temp.path(),
        "pkg.beta",
        b"export const v = 1;\n",
        None,
    );

    let web_lease = Arc::new(store.acquire("web").unwrap());
    let bridge = ProtocolDescriptor {
        name: "rsi.desktop.bridge".into(),
        version: 8,
    };
    let pool = rsi_web_assets::SharedAssetPool::with_budget(ByteBudget::new(1024 * 1024).unwrap());
    let graph = Arc::new(WebModuleGraph::with_shared_pool(pool.clone(), bridge.clone()).unwrap());
    let spec_alpha = EnabledWebModuleSpec {
        package: "pkg.alpha".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec![],
        config: None,
        pinned_digest: None,
    };
    let spec_beta_v1 = EnabledWebModuleSpec {
        package: "pkg.beta".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec![],
        config: Some(json!({"step": 1})),
        pinned_digest: None,
    };

    let pub1 = graph
        .stage_workbench(
            WorkbenchSource::LeasedPackage(&web_lease),
            Some(&store),
            &[spec_alpha.clone(), spec_beta_v1.clone()],
            false,
        )
        .unwrap()
        .publish(None)
        .unwrap();
    assert!(
        graph
            .get_asset("/document/plugins/view.js")
            .await
            .unwrap()
            .is_some(),
        "R1: LeasedPackage with ExportKind::WebAssets workbench must serve nested ES modules"
    );
    let before = pool.used();
    assert!(before < source_map.len());
    assert_eq!(
        graph
            .get_asset("/document/main.js.map")
            .await
            .unwrap()
            .unwrap()
            .bytes
            .as_bytes(),
        source_map
    );
    assert_eq!(pool.used(), before + source_map.len());
    let boot1 = graph.current().unwrap().boot_manifest().clone();
    let alpha_entry_url = boot1
        .modules
        .iter()
        .find(|m| m.id == "pkg.alpha")
        .unwrap()
        .entry_url
        .clone();
    let alpha_lazy_url = alpha_entry_url.replace("/index.js", "/lazy.js");

    // R16: Client leases Gen 1, then sibling `pkg.beta` hot-swaps to Gen 2, and client drops Gen 1 lease!
    let lease1 = graph.acquire_retained_lease(&pub1.revision).unwrap();
    let spec_beta_v2 = EnabledWebModuleSpec {
        config: Some(json!({"step": 2})),
        ..spec_beta_v1
    };
    let pub2 = graph
        .stage_workbench(
            WorkbenchSource::LeasedPackage(&web_lease),
            Some(&store),
            &[spec_alpha.clone(), spec_beta_v2.clone()],
            false,
        )
        .unwrap()
        .publish(Some(&pub1.revision))
        .unwrap();
    drop(lease1);
    assert!(!graph.has_retained_revision(&pub1.revision));
    assert_eq!(
        graph
            .get_asset(&alpha_lazy_url).await
            .unwrap()
            .expect("R16: lazy relative import on unchanged module must resolve after predecessor generation retires")
            .bytes
            .as_bytes(),
        alpha_lazy
    );

    // S10: Identical refresh while `current` is leased must consume 0 retiring slots!
    let _lease2 = graph.acquire_retained_lease(&pub2.revision).unwrap();
    for _ in 0..4 {
        let used = graph.retained_bytes();
        let candidate = graph
            .stage_workbench(
                WorkbenchSource::LeasedPackage(&web_lease),
                Some(&store),
                &[spec_alpha.clone(), spec_beta_v2.clone()],
                false,
            )
            .unwrap();
        assert_eq!(
            graph.retained_bytes(),
            used,
            "identical staging duplicated the rendered document"
        );
        let same = candidate.publish(Some(&pub2.revision)).unwrap();
        assert_eq!(same.revision, pub2.revision);
        assert!(!same.reload_required);
    }
    assert_eq!(
        graph.retiring_lease_count(),
        0,
        "S10: identical refreshes must not push retiring generations"
    );

    // R45: Invalid UTF-8 `index.html` must fail during staging before touching `current`!
    let bad_utf8_dir = temp.path().join("bad-utf8-wb");
    std::fs::create_dir_all(&bad_utf8_dir).unwrap();
    std::fs::write(bad_utf8_dir.join("index.html"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(matches!(
        graph.stage_workbench(WorkbenchSource::Directory(&bad_utf8_dir), None, &[], false,),
        Err(AssetError::Invalid(_))
    ));
    assert_eq!(
        graph.current().unwrap().revision(),
        pub2.revision,
        "R45: invalid UTF-8 candidate must be rejected during stage without clobbering current"
    );

    // R29: Oversized directory asset (> remaining budget) is rejected at pre-read reservation!
    let tight_graph = Arc::new(
        WebModuleGraph::with_budget(ByteBudget::new(4096).unwrap(), bridge.clone()).unwrap(),
    );
    let big_dir = temp.path().join("big-wb");
    std::fs::create_dir_all(&big_dir).unwrap();
    std::fs::write(big_dir.join("index.html"), vec![b'a'; 16 * 1024]).unwrap();
    assert!(matches!(
        tight_graph.stage_workbench(WorkbenchSource::Directory(&big_dir), None, &[], false,),
        Err(AssetError::Capacity)
    ));
}

#[tokio::test]
async fn shared_asset_pool_deduplicates_control_and_module_graph_buffers_and_preserves_leases() {
    use rsi_api_http::HttpAssetsContract;
    use rsi_host::{HostBuilder, Profile, ProfileEntry};
    use rsi_meta::{ConfigValue, UpdateMode};
    use rsi_web_assets::{
        SharedAssetPool, SharedAssetPoolContract, WebAssetControlContract, WebAssetsFactory,
        WorkbenchSource,
    };

    #[derive(Debug)]
    struct PoolProvider(SharedAssetPool);
    #[async_trait::async_trait]
    impl rsi_meta::PluginFactory for PoolProvider {
        fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
            Ok(rsi_meta::PreparedActivation::new(ConfigValue::Null))
        }
        async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
            let supply = plan
                .context()
                .provide_local::<SharedAssetPoolContract>(Arc::new(self.0.clone()))?;
            plan.defer(
                "drop pool",
                Box::new(move || {
                    Box::pin(async move {
                        drop(supply);
                        Ok(())
                    })
                }),
            )
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("bundle");
    let doc_dir = root.join("document");
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::create_dir_all(doc_dir.join("assets")).unwrap();

    let large_js = vec![b'J'; 512 * 1024];
    let large_map = vec![b'M'; 768 * 1024];
    std::fs::write(
        root.join("index.html"),
        b"<!doctype html><html><head></head><body>root</body></html>",
    )
    .unwrap();
    std::fs::write(
        doc_dir.join("index.html"),
        b"<!doctype html><html><head></head><body>doc</body></html>",
    )
    .unwrap();
    for dir in [&root, &doc_dir] {
        std::fs::write(dir.join("assets/workbench.js"), &large_js).unwrap();
        std::fs::write(dir.join("assets/workbench.js.map"), &large_map).unwrap();
    }

    let pool = SharedAssetPool::with_budget(ByteBudget::new(4 * 1024 * 1024).unwrap());
    let bridge = ProtocolDescriptor {
        name: "rsi.desktop.bridge".into(),
        version: 9,
    };
    let graph = Arc::new(WebModuleGraph::with_shared_pool(pool.clone(), bridge).unwrap());
    let pub1 = graph
        .stage_workbench(WorkbenchSource::Directory(&doc_dir), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    let after_graph = pool.used();
    assert!(
        after_graph >= large_js.len() && after_graph - large_js.len() < 16 * 1024,
        "source maps must stay cold until requested"
    );

    let mut builder = HostBuilder::without_paths("native");
    builder
        .register_local_contract::<HttpAssetsContract>()
        .unwrap();
    builder
        .register_local_contract::<WebAssetControlContract>()
        .unwrap();
    builder
        .register_local_contract::<SharedAssetPoolContract>()
        .unwrap();
    builder
        .register_linked(
            "test.pool",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(PoolProvider(pool.clone())),
        )
        .unwrap();
    builder
        .register_linked(
            "rsi.web.assets",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(WebAssetsFactory),
        )
        .unwrap();
    let host = builder.build().unwrap();
    let profile = Profile::new(vec![
        ProfileEntry::new("pool", "test.pool", ConfigValue::Null),
        ProfileEntry::new(
            "assets",
            "rsi.web.assets",
            serde_json::json!({
                "directory": root,
                "files": ["index.html", "assets/workbench.js", "assets/workbench.js.map"]
            }),
        ),
    ]);
    let running = host.start(profile).await.unwrap();
    let http_assets = running.lookup_local::<HttpAssetsContract>().unwrap();

    // Identical files in WebAssetControl and WebModuleGraph MUST share the exact same backing buffer pointer!
    let ctrl_js = http_assets
        .get("/assets/workbench.js")
        .await
        .unwrap()
        .unwrap();
    let graph_js = graph
        .get_asset("/document/assets/workbench.js")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ctrl_js.bytes.as_bytes().as_ptr(),
        graph_js.bytes.as_bytes().as_ptr(),
        "identical /assets/workbench.js and /document/assets/workbench.js must share one RetainedBytes buffer"
    );
    let ctrl_map = http_assets
        .get("/assets/workbench.js.map")
        .await
        .unwrap()
        .unwrap();
    let graph_map = graph
        .get_asset("/document/assets/workbench.js.map")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ctrl_map.bytes.as_bytes().as_ptr(),
        graph_map.bytes.as_bytes().as_ptr(),
        "identical source map files must share one RetainedBytes buffer"
    );
    // Total retained bytes must NOT double-charge the 1.25 MiB duplicated assets!
    let after_both = pool.used();
    assert!(
        (large_map.len()..large_map.len() + 16 * 1024).contains(&(after_both - after_graph)),
        "shared pool must not double-buffer duplicated assets: after_graph={after_graph}, after_both={after_both}"
    );

    // Failed candidate rollback preserves current generation and releases temporary bytes.
    let bad_dir = temp.path().join("bad-doc");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(bad_dir.join("index.html"), [0xff, 0xfe]).unwrap();
    assert!(matches!(
        graph.stage_workbench(WorkbenchSource::Directory(&bad_dir), None, &[], false),
        Err(AssetError::Invalid(_))
    ));
    assert_eq!(graph.current().unwrap().revision(), pub1.revision);

    // Retiring generation limit (MAX_RETIRING_GENERATIONS = 2) still holds cleanly under SharedAssetPool.
    let lease1 = graph.acquire_retained_lease(&pub1.revision).unwrap();
    let doc_dir2 = temp.path().join("doc2");
    std::fs::create_dir_all(doc_dir2.join("assets")).unwrap();
    std::fs::write(
        doc_dir2.join("index.html"),
        b"<!doctype html><html><head></head><body>doc2</body></html>",
    )
    .unwrap();
    std::fs::write(doc_dir2.join("assets/workbench.js"), &large_js).unwrap();
    let pub2 = graph
        .stage_workbench(WorkbenchSource::Directory(&doc_dir2), None, &[], false)
        .unwrap()
        .publish(Some(&pub1.revision))
        .unwrap();
    let lease2 = graph.acquire_retained_lease(&pub2.revision).unwrap();
    let doc_dir3 = temp.path().join("doc3");
    std::fs::create_dir_all(doc_dir3.join("assets")).unwrap();
    std::fs::write(
        doc_dir3.join("index.html"),
        b"<!doctype html><html><head></head><body>doc3</body></html>",
    )
    .unwrap();
    let pub3 = graph
        .stage_workbench(WorkbenchSource::Directory(&doc_dir3), None, &[], false)
        .unwrap()
        .publish(Some(&pub2.revision))
        .unwrap();
    let lease3 = graph.acquire_retained_lease(&pub3.revision).unwrap();
    let doc_dir4 = temp.path().join("doc4");
    std::fs::create_dir_all(&doc_dir4).unwrap();
    std::fs::write(
        doc_dir4.join("index.html"),
        b"<!doctype html><html><head></head><body>doc4</body></html>",
    )
    .unwrap();
    assert!(matches!(
        graph
            .stage_workbench(WorkbenchSource::Directory(&doc_dir4), None, &[], false)
            .unwrap()
            .publish(Some(&pub3.revision)),
        Err(AssetError::RetiringGenerationsFull)
    ));

    drop((
        ctrl_js, graph_js, ctrl_map, graph_map, lease1, lease2, lease3, graph,
    ));
    assert!(running.shutdown().await.is_clean());
    assert_eq!(
        pool.used(),
        0,
        "dropping all generations and closing WebAssetControl must return pool to 0"
    );
}

#[tokio::test]
async fn only_digest_named_directory_maps_can_defer_verification() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html></html>").unwrap();
    let original = br#"{"version":3}"#;
    let forged = br#"{"version":9}"#;
    let digest = format!("{:x}", Sha256::digest(original));
    let map = format!("sha256-{digest}.map");
    let path = dir.path().join(&map);
    std::fs::write(&path, forged).unwrap();
    std::fs::hard_link(&path, dir.path().join("ordinary.map")).unwrap();
    let malformed = format!("sha256-{}x.map", &digest[..63]);
    let script = format!("sha256-{digest}.js");
    std::fs::write(dir.path().join(&malformed), forged).unwrap();
    std::fs::write(dir.path().join(&script), forged).unwrap();

    let graph = Arc::new(
        WebModuleGraph::new(ProtocolDescriptor {
            name: "rsi.desktop.bridge".into(),
            version: 11,
        })
        .unwrap(),
    );
    graph
        .stage_workbench(WorkbenchSource::Directory(dir.path()), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    let url = format!("/document/{map}");
    assert!(graph.get_asset(&url).await.is_err());
    std::fs::remove_file(dir.path().join(&script)).unwrap();
    for name in [script.as_str(), &malformed, "ordinary.map"] {
        let asset = graph
            .get_asset(&format!("/document/{name}"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asset.bytes.as_bytes(), forged);
    }
    std::fs::write(&path, original).unwrap();
    let asset = graph.get_asset(&url).await.unwrap().unwrap();
    assert_eq!(asset.bytes.as_bytes(), original);

    let mut tree = pack_workbench_tree(&[("index.html", b"<html></html>"), (&map, original)]);
    *tree.last_mut().unwrap() ^= 1;
    assert!(matches!(
        graph.stage_workbench(WorkbenchSource::Archive(&tree_file(&tree)), None, &[], false),
        Err(AssetError::Invalid(reason)) if reason.contains("digest mismatch")
    ));
}

#[tokio::test]
async fn cold_preview_rejects_replacement_then_shares_a_verified_generation() {
    use rsi_web_assets::SharedAssetPool;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("assets/preview-xls.js");
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    std::fs::write(dir.path().join("index.html"), b"<html><body></body></html>").unwrap();
    let content = vec![b'a'; 128 * 1024];
    std::fs::write(&path, &content).unwrap();
    let pool = SharedAssetPool::with_budget(ByteBudget::new(160 * 1024).unwrap());
    let graph = Arc::new(
        WebModuleGraph::with_shared_pool(
            pool.clone(),
            ProtocolDescriptor {
                name: "rsi.desktop.bridge".into(),
                version: 11,
            },
        )
        .unwrap(),
    );
    graph
        .stage_workbench(WorkbenchSource::Directory(dir.path()), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    let before = pool.used();
    assert!(before < 16 * 1024);
    let url = "/document/assets/preview-xls.js";
    std::fs::write(&path, vec![b'b'; content.len()]).unwrap();
    assert!(graph.get_asset(url).await.is_err());
    assert_eq!(pool.used(), before);
    std::fs::write(&path, &content).unwrap();
    let (first, second) = tokio::join!(graph.get_asset(url), graph.get_asset(url));
    let first = first.unwrap().unwrap().bytes;
    let second = second.unwrap().unwrap().bytes;
    assert_eq!(first.as_bytes(), content);
    assert_eq!(first.as_bytes().as_ptr(), second.as_bytes().as_ptr());
    assert_eq!(pool.used(), before + content.len());
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        graph
            .get_asset(url)
            .await
            .unwrap()
            .unwrap()
            .bytes
            .as_bytes(),
        content
    );
}

#[tokio::test]
async fn archive_keeps_cold_ranges_pinned_and_bounds_the_header_before_allocating() {
    use rsi_web_assets::SharedAssetPool;
    let pool = SharedAssetPool::with_budget(ByteBudget::new(192 * 1024).unwrap());
    let graph = Arc::new(
        WebModuleGraph::with_shared_pool(
            pool.clone(),
            ProtocolDescriptor {
                name: "rsi.desktop.bridge".into(),
                version: 11,
            },
        )
        .unwrap(),
    );
    let bad = tree_file(b"RSITREE1\xff\xff\xff\xff");
    assert!(matches!(
        graph.stage_workbench(WorkbenchSource::Archive(&bad), None, &[], false),
        Err(AssetError::Invalid(_))
    ));
    let xls = vec![3; 64 * 1024];
    let layout = vec![1; 16 * 1024];
    let map = vec![7; 64 * 1024];
    let archive = tree_file(&pack_workbench_tree(&[
        ("assets/preview-xls.js", &xls),
        ("assets/preview-layout.js", &layout),
        ("index.html", b"<html><body></body></html>"),
        ("assets/workbench.js.map", &map),
    ]));
    graph
        .stage_workbench(WorkbenchSource::Archive(&archive), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    drop(archive);
    assert!(pool.used() < 16 * 1024);
    let (first, second, third) = tokio::join!(
        graph.get_asset("/document/assets/preview-xls.js"),
        graph.get_asset("/document/assets/workbench.js.map"),
        graph.get_asset("/document/assets/preview-layout.js"),
    );
    assert_eq!(third.unwrap().unwrap().bytes.as_bytes(), layout);
    assert_eq!(first.unwrap().unwrap().bytes.as_bytes(), xls);
    assert_eq!(second.unwrap().unwrap().bytes.as_bytes(), map);
}

#[test]
fn pinned_digest_enforces_exact_outer_package_match_and_bounds_web_public_config() {
    let temp = tempfile::tempdir().unwrap();
    let store = PackageStore::open(&temp.path().join("packages")).unwrap();
    let real_digest = install_web_module_package(
        &store,
        temp.path(),
        "pkg.pinned",
        b"export function mount() {}",
        None,
    );
    let workbench = pack_workbench_tree(&[
        ("index.html", b"<html><body></body></html>"),
        ("assets/workbench.js", b"export const ok = true;"),
    ]);
    let graph = Arc::new(
        WebModuleGraph::new(ProtocolDescriptor {
            name: "rsi.desktop.bridge".into(),
            version: 11,
        })
        .unwrap(),
    );

    // 1. Matching `pinned_digest` succeeds.
    let ok_spec = EnabledWebModuleSpec {
        package: "pkg.pinned".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec![],
        config: Some(json!({ "hostId": "default", "nested": { "flag": true } })),
        pinned_digest: Some(real_digest),
    };
    let pub_ok = graph
        .stage_workbench(
            WorkbenchSource::Archive(&tree_file(&workbench)),
            Some(&store),
            std::slice::from_ref(&ok_spec),
            false,
        )
        .unwrap()
        .publish(None)
        .unwrap();
    assert!(!pub_ok.revision.is_empty());

    // 2. Mismatched `pinned_digest` fails closed!
    let wrong_digest_spec = EnabledWebModuleSpec {
        pinned_digest: Some("0".repeat(64)),
        ..ok_spec.clone()
    };
    let err = graph
        .stage_workbench(
            WorkbenchSource::Archive(&tree_file(&workbench)),
            Some(&store),
            std::slice::from_ref(&wrong_digest_spec),
            false,
        )
        .unwrap_err();
    assert!(
        matches!(err, AssetError::Invalid(ref msg) if msg.contains("digest mismatch")),
        "expected digest mismatch rejection, got {err:?}"
    );

    // 3. `web_public_config` nesting depth > 8 fails closed!
    let mut deep = json!("leaf");
    for _ in 0..10 {
        deep = json!({ "next": deep });
    }
    let deep_spec = EnabledWebModuleSpec {
        config: Some(deep),
        ..ok_spec.clone()
    };
    assert!(
        matches!(
            graph.stage_workbench(
                WorkbenchSource::Archive(&tree_file(&workbench)),
                Some(&store),
                std::slice::from_ref(&deep_spec),
                false,
            ),
            Err(AssetError::Invalid(_))
        ),
        "web_public_config exceeding depth 8 must be rejected"
    );

    // 4. `web_public_config` byte length > 16 KiB fails closed!
    let huge_spec = EnabledWebModuleSpec {
        config: Some(json!({ "blob": "a".repeat(17 * 1024) })),
        ..ok_spec
    };
    assert!(
        matches!(
            graph.stage_workbench(
                WorkbenchSource::Archive(&tree_file(&workbench)),
                Some(&store),
                std::slice::from_ref(&huge_spec),
                false,
            ),
            Err(AssetError::Invalid(_))
        ),
        "web_public_config exceeding 16 KiB must be rejected"
    );
}

#[tokio::test]
async fn hardlinked_public_and_document_assets_reuse_resident_and_deferred_stamps() {
    use rsi_api_http::HttpAssetsContract;
    use rsi_host::{HostBuilder, Profile, ProfileEntry};
    use rsi_meta::{ConfigValue, UpdateMode};
    use rsi_web_assets::{
        SharedAssetPool, SharedAssetPoolContract, WebAssetControlContract, WebAssetsFactory,
        WorkbenchSource,
    };

    #[derive(Debug)]
    struct PoolProvider(SharedAssetPool);
    #[async_trait::async_trait]
    impl rsi_meta::PluginFactory for PoolProvider {
        fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
            Ok(rsi_meta::PreparedActivation::new(ConfigValue::Null))
        }
        async fn activate(&self, plan: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
            let supply = plan
                .context()
                .provide_local::<SharedAssetPoolContract>(Arc::new(self.0.clone()))?;
            plan.defer(
                "drop pool",
                Box::new(move || {
                    Box::pin(async move {
                        drop(supply);
                        Ok(())
                    })
                }),
            )
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("bundle");
    let doc_dir = root.join("document");
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::create_dir_all(doc_dir.join("assets")).unwrap();
    std::fs::write(
        root.join("index.html"),
        b"<!doctype html><html><head></head><body>root</body></html>",
    )
    .unwrap();
    std::fs::write(
        doc_dir.join("index.html"),
        b"<!doctype html><html><head></head><body>doc</body></html>",
    )
    .unwrap();
    let js_bytes = vec![b'X'; 128 * 1024];
    let map_bytes = vec![b'Y'; 256 * 1024];
    std::fs::write(doc_dir.join("assets/workbench.js"), &js_bytes).unwrap();
    std::fs::write(doc_dir.join("assets/workbench.js.map"), &map_bytes).unwrap();
    std::fs::hard_link(
        doc_dir.join("assets/workbench.js"),
        root.join("assets/workbench.js"),
    )
    .unwrap();
    std::fs::hard_link(
        doc_dir.join("assets/workbench.js.map"),
        root.join("assets/workbench.js.map"),
    )
    .unwrap();

    let pool = SharedAssetPool::with_budget(ByteBudget::new(2 * 1024 * 1024).unwrap());
    let bridge = ProtocolDescriptor {
        name: "rsi.desktop.bridge".into(),
        version: 9,
    };
    let graph = Arc::new(WebModuleGraph::with_shared_pool(pool.clone(), bridge).unwrap());
    graph
        .stage_workbench(WorkbenchSource::Directory(&doc_dir), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();

    let mut builder = HostBuilder::without_paths("native");
    builder
        .register_local_contract::<HttpAssetsContract>()
        .unwrap();
    builder
        .register_local_contract::<WebAssetControlContract>()
        .unwrap();
    builder
        .register_local_contract::<SharedAssetPoolContract>()
        .unwrap();
    builder
        .register_linked(
            "test.pool",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(PoolProvider(pool.clone())),
        )
        .unwrap();
    builder
        .register_linked(
            "rsi.web.assets",
            "1",
            UpdateMode::RestartRequired,
            Arc::new(WebAssetsFactory),
        )
        .unwrap();
    let host = builder.build().unwrap();
    let running = host
        .start(Profile::new(vec![
            ProfileEntry::new("pool", "test.pool", ConfigValue::Null),
            ProfileEntry::new(
                "assets",
                "rsi.web.assets",
                serde_json::json!({
                    "directory": root,
                    "files": ["index.html", "assets/workbench.js", "assets/workbench.js.map"]
                }),
            ),
        ]))
        .await
        .unwrap();
    let http_assets = running.lookup_local::<HttpAssetsContract>().unwrap();

    let ctrl_js = http_assets
        .get("/assets/workbench.js")
        .await
        .unwrap()
        .unwrap();
    let graph_js = graph
        .get_asset("/document/assets/workbench.js")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ctrl_js.bytes.as_bytes().as_ptr(),
        graph_js.bytes.as_bytes().as_ptr()
    );

    let ctrl_map = http_assets
        .get("/assets/workbench.js.map")
        .await
        .unwrap()
        .unwrap();
    let graph_map = graph
        .get_asset("/document/assets/workbench.js.map")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ctrl_map.bytes.as_bytes().as_ptr(),
        graph_map.bytes.as_bytes().as_ptr()
    );
    drop((ctrl_js, graph_js, ctrl_map, graph_map, graph));
    assert!(running.shutdown().await.is_clean());
    assert_eq!(pool.used(), 0);
}
