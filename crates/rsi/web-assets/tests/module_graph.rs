#![allow(clippy::too_many_lines)]

use rsi_api_protocol::{ByteBudget, ProtocolDescriptor};
use rsi_packages::{
    Export, ExportKind, FileRecord, InstallSource, Interface, Manifest, PackageStore, Provenance,
};
use rsi_web_assets::{
    AssetError, EnabledWebModuleSpec, WebBootManifest, WebModuleAbi, WebModuleGraph,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeMap, path::Path, sync::Arc};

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

#[test]
fn module_graph_lease_failure_rollback_and_reload_fence() {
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

    let graph = Arc::new(WebModuleGraph::with_budget(
        ByteBudget::new(1024 * 1024).unwrap(),
    ));
    let bridge = ProtocolDescriptor {
        name: "rsi.desktop.bridge".into(),
        version: 6,
    };

    // 1. Publish Gen 1 with ONLY `pkg.enabled` enabled in HostProfile.
    let spec_enabled = EnabledWebModuleSpec {
        package: "pkg.enabled".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec!["style.css".into()],
        config: Some(json!({"slot": "sidebar"})),
    };
    let pub1 = graph
        .stage_candidate(
            &workbench,
            Some(&store),
            std::slice::from_ref(&spec_enabled),
            false,
        )
        .unwrap()
        .publish(None)
        .unwrap();
    assert!(!pub1.reload_required);

    // Installed-but-unenabled package has ZERO scripts in boot manifest and ZERO PackageLease pinned!
    let boot1 = graph.boot_manifest(&bridge).unwrap();
    assert_eq!(boot1.modules.len(), 1);
    assert_eq!(boot1.modules[0].id, "pkg.enabled");
    assert_eq!(boot1.modules[0].abi, WebModuleAbi::RsiEsmV1);
    store.uninstall(&["pkg.unenabled".into()]).unwrap();
    assert_eq!(
        store.collect().unwrap(),
        vec![unenabled_digest],
        "unenabled package must have zero active PackageLease"
    );

    // Verify rendered /document/ HTML embeds non-executing JSON boot tag, strict CSP, and O(1) cached retention.
    let html_asset = graph.render_document_html(&bridge).unwrap();
    let retained_after_first = graph.retained_bytes();
    let html_asset_second = graph.render_document_html(&bridge).unwrap();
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
    assert_eq!(parsed_boot.revision, pub1.revision);
    assert_eq!(parsed_boot.desktop_bridge.version, 6);
    let csp = html_asset
        .policy
        .content_security_policy("http://127.0.0.1:8787")
        .unwrap();
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("object-src 'none'"));

    // Acquire lease on Gen 1.
    let lease1 = graph.acquire_lease(&pub1.revision).unwrap();

    // 2. Corrupt candidate (tampered workbench digest & oversized budget) rolls back cleanly, preserving Gen 1!
    let mut corrupt_tree = workbench.clone();
    let last_idx = corrupt_tree.len() - 1;
    corrupt_tree[last_idx] ^= 0xff;
    assert!(
        graph
            .stage_candidate(
                &corrupt_tree,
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
            .unwrap()
            .is_some(),
        "Gen 1 must remain completely live after candidate failure"
    );

    // 3. Additive module (`pkg.cjs` with `abi: "rsi-cjs-v1"`) publishes without requiring reload (`reload_required == false`).
    let _cjs_digest = install_web_module_package(
        &store,
        temp.path(),
        "pkg.cjs",
        b"window.__ModuleLoader__.load({ id: 'pkg.cjs', factory() { return {}; } });\n",
        None,
    );
    let spec_cjs = EnabledWebModuleSpec {
        package: "pkg.cjs".into(),
        export: "client".into(),
        abi: WebModuleAbi::SyncCjsV1,
        entry: "index.js".into(),
        styles: vec![],
        config: None,
    };
    let pub2 = graph
        .stage_candidate(
            &workbench,
            Some(&store),
            &[spec_enabled.clone(), spec_cjs.clone()],
            false,
        )
        .unwrap()
        .publish(Some(&pub1.revision))
        .unwrap();
    assert!(
        !pub2.reload_required,
        "additive module activation must not require full page reload"
    );
    let boot2 = graph.boot_manifest(&bridge).unwrap();
    assert_eq!(
        boot1.core_sha256, boot2.core_sha256,
        "core_sha256 must stay unchanged across module-only publications"
    );
    let boot2_enabled = boot2.modules.iter().find(|m| m.id == "pkg.enabled").unwrap();
    assert_eq!(
        boot1.modules[0].module_digest, boot2_enabled.module_digest,
        "unchanged module must keep identical content module_digest even when entry_url revision changes"
    );
    assert_eq!(
        boot1.modules[0].entry_sha256,
        format!("{:x}", Sha256::digest(b"export function mount() { return 'enabled-v1'; }\n")),
        "entry_sha256 must be pure content SHA-256 rather than an mtime stamp"
    );

    // P1-6 two-predecessor retention:
    // Tab A stays paused on Gen 1 (`lease1`), Tab B pauses on Gen 2 (`lease2`), and fast Tab C moves to Gen 3!
    let lease2 = graph.acquire_lease(&pub2.revision).unwrap();
    let pub3 = graph
        .stage_candidate(
            &workbench,
            Some(&store),
            std::slice::from_ref(&spec_cjs),
            false,
        )
        .unwrap()
        .publish(Some(&pub2.revision))
        .unwrap();
    assert!(
        !pub3.reload_required,
        "disabling a web_module hot-disposes in place without requiring full page reload"
    );
    let lease3 = graph.acquire_lease(&pub3.revision).unwrap();
    assert!(
        graph.has_retained_revision(&pub1.revision)
            && graph.has_retained_revision(&pub2.revision)
            && graph.has_retained_revision(&pub3.revision),
        "current + 2 leased retiring generations must all remain retained simultaneously"
    );
    assert!(
        graph
            .get_asset(&boot1.modules[0].entry_url)
            .unwrap()
            .is_some()
            && graph
                .get_asset(&boot2.modules[1].entry_url)
                .unwrap()
                .is_some(),
        "both leased retiring generations must keep serving their versioned module URLs"
    );

    // While 2 retiring generations (`lease1` and `lease2`) AND `current` (`lease3`) are leased,
    // a 3rd leased retirement (Gen 4) is rejected with Capacity while keeping all 3 readable!
    let spec_cjs_cfg = EnabledWebModuleSpec {
        config: Some(json!({"fast": true})),
        ..spec_cjs.clone()
    };
    let blocked_cand = graph
        .stage_candidate(
            &workbench,
            Some(&store),
            std::slice::from_ref(&spec_cjs_cfg),
            false,
        )
        .unwrap();
    assert!(matches!(
        blocked_cand.publish(Some(&pub3.revision)),
        Err(AssetError::Capacity)
    ));
    assert_eq!(graph.current().unwrap().revision(), pub3.revision);

    // Dropping Tab A's lease (`lease1`) frees 1 retiring slot and fires `lease_released`!
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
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
    });
    assert!(
        !graph.has_retained_revision(&pub1.revision),
        "unleased Gen 1 must no longer report retained"
    );

    // Now Gen 4 publishes cleanly while `lease2` (Gen 2) and `lease3` (Gen 3) occupy the 2 retiring slots!
    let pub4 = graph
        .stage_candidate(
            &workbench,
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

#[test]
fn leased_workbench_package_verifies_files_hashes_stylesheet_order_and_keeps_fresh_boot_reload_false()
 {
    use rsi_web_assets::WorkbenchSource;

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
    let graph = Arc::new(WebModuleGraph::with_budget(
        ByteBudget::new(1024 * 1024).unwrap(),
    ));
    let bridge = ProtocolDescriptor {
        name: "rsi.desktop.bridge".into(),
        version: 6,
    };

    let spec_ab = EnabledWebModuleSpec {
        package: "pkg.styles".into(),
        export: "client".into(),
        abi: WebModuleAbi::RsiEsmV1,
        entry: "index.js".into(),
        styles: vec!["a.css".into(), "b.css".into()],
        config: None,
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
    let fresh_boot = graph.boot_manifest(&bridge).unwrap();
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
    std::fs::write(
        open_dir.join("main.js"),
        b"import './plugins/view.js';\n",
    )
    .unwrap();
    std::fs::write(
        open_dir.join("plugins/view.js"),
        b"export const ok = true;\n",
    )
    .unwrap();
    let dir_graph = Arc::new(WebModuleGraph::with_budget(
        ByteBudget::new(1024 * 1024).unwrap(),
    ));
    let pub_dir = dir_graph
        .stage_workbench(WorkbenchSource::Directory(&open_dir), None, &[], false)
        .unwrap()
        .publish(None)
        .unwrap();
    assert!(!pub_dir.reload_required);
    assert!(
        dir_graph
            .get_asset("/document/plugins/view.js")
            .unwrap()
            .is_some(),
        "WorkbenchSource::Directory must serve nested ES modules directly without RSITREE1"
    );
}
