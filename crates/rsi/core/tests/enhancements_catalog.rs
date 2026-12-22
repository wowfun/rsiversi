//! Batch 5 acceptance tests for `enhancements/catalog/1` (`rsi-configuration-api` v16):
//! - `Ready => profile-leaves/preview/4 succeeds` invariant
//! - Scenario 1: built-in read-only `standard` Host Profile
//! - Scenario 2: under-authorized / non-owner device (`PackageMarket` fence + missing leaf grant)
//! - Scenario 3: concurrent Profile source edit after preview -> `Failure::Conflict`
//! - Scenario 4: newly selected package while old generation lease is still running + local provenance honesty

#![cfg(any(unix, windows))]

use rsi::{
    ApplicationCatalogMetadata, HostProfileId, ProfileCatalog, RunningRsi, StandardComposition,
};
use rsi_api_protocol::{ApiError, ApiOutput, ByteBudget, CallOrigin, OperationSpec};
use rsi_configuration_api::enhancements::{
    ConfigurationStatus, EditableLeafMode, EnhancementCatalog, HostEdition, NextAction,
    Operation as EnhancementsOp, PackageAuthorityAccess, PackageProvenance,
};
use rsi_configuration_api::leaf::{
    Change, ChangeKind, Commit, Failure, Grant, GrantScope, Grants, Operation as LeafOp, Preview,
    PreviewRequest, Principal, Reply, SetGrant,
};
use rsi_host::HostPaths;
use rsi_packages::{Export, ExportKind, FileRecord, InstallSource, Manifest, PackageStore, Provenance};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn canonical_temp_paths(temp: &tempfile::TempDir) -> HostPaths {
    let root = temp.path().canonicalize().unwrap();
    HostPaths::new(
        root.join("config"),
        root.join("data"),
        root.join("state"),
        root.join("cache"),
        root.join("tmp"),
    )
    .unwrap()
}

fn minimal_composition(paths: HostPaths) -> StandardComposition {
    StandardComposition::new(
        paths,
        BTreeMap::new(),
        None,
        ApplicationCatalogMetadata::default(),
    )
}

async fn call_raw(
    running: &RunningRsi,
    origin: CallOrigin,
    spec: OperationSpec,
    input: &impl Serialize,
) -> rsi_api_protocol::Result<Value> {
    let input = ByteBudget::default().encode(input, spec.maximum_request_bytes)?;
    let ApiOutput::Reply(reply) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), origin)?
        .invoke(input)
        .await?
    else {
        panic!("expected finite JSON reply");
    };
    Ok(serde_json::from_slice(reply.json.as_bytes()).unwrap())
}

async fn read_enhancements_catalog(
    running: &RunningRsi,
    origin: CallOrigin,
) -> rsi_api_protocol::Result<EnhancementCatalog> {
    let value = call_raw(running, origin, EnhancementsOp::Catalog.spec(), &json!({})).await?;
    let catalog: EnhancementCatalog = serde_json::from_value(value).unwrap();
    let expected_epoch = running.connection_description().unwrap().host_epoch.clone();
    catalog.validate(&expected_epoch)?;
    Ok(catalog)
}

async fn call_leaf<T: DeserializeOwned>(
    running: &RunningRsi,
    origin: CallOrigin,
    op: LeafOp,
    input: &impl Serialize,
) -> Reply<T> {
    match call_raw(running, origin, op.spec(), input).await {
        Ok(value) => Ok(Ok(serde_json::from_value(value).unwrap())),
        Err(ApiError::Domain(bytes)) => Ok(Err(serde_json::from_slice(bytes.as_bytes()).unwrap())),
        Err(error) => Err(error),
    }
}

async fn set_leaf_grant(running: &RunningRsi, scope: Grant, granted: bool) {
    let grants: Grants = call_leaf(running, CallOrigin::Local, LeafOp::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    let updated: Grants = call_leaf(
        running,
        CallOrigin::Local,
        LeafOp::SetGrant,
        &SetGrant {
            expected: grants.revision,
            scope,
            granted,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!updated.revision.is_empty());
}

async fn grant_configuration(running: &RunningRsi, device: &rsi_api_protocol::DeviceId) {
    let grants = call_raw(
        running,
        CallOrigin::Local,
        rsi_configuration_api::ConfigurationOperation::Grants.spec(),
        &json!({}),
    )
    .await
    .unwrap();
    let revision = grants["revision"].as_str().unwrap().to_owned();
    let _ = call_raw(
        running,
        CallOrigin::Local,
        rsi_configuration_api::ConfigurationOperation::SetGrant.spec(),
        &json!({
            "device": device,
            "expected_revision": revision,
            "granted": true
        }),
    )
    .await
    .unwrap();
}

fn install_local_web_package(store: &PackageStore, temp_root: &std::path::Path, version: &str) -> String {
    let dir = temp_root.join(format!("pkg-web-{version}"));
    let assets_dir = dir.join("assets");
    std::fs::create_dir_all(&assets_dir).unwrap();
    let payload = format!("console.log('web-{version}');").into_bytes();
    let file_path = assets_dir.join("app.js");
    std::fs::write(&file_path, &payload).unwrap();
    let file_digest = hex::encode(Sha256::digest(&payload));

    let manifest = Manifest {
        format: 2,
        name: "web".into(),
        version: version.into(),
        target: "portable".into(),
        edition: None,
        capabilities: None,
        dependencies: vec![],
        files: vec![FileRecord {
            path: "assets/app.js".into(),
            bytes: payload.len() as u64,
            digest: file_digest,
            executable: false,
        }],
        exports: BTreeMap::from([(
            "web".into(),
            Export {
                kind: ExportKind::WebAssets,
                path: "assets".into(),
                index_digest: None,
            },
        )]),
        requires: vec![],
    };
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let expected_digest = hex::encode(Sha256::digest(&bytes));
    let resolution = store
        .install(
            &[InstallSource {
                directory: dir,
                manifest: bytes,
                provenance: Provenance::Local,
            }],
            &[],
            &[],
            "portable",
        )
        .unwrap();
    assert_eq!(resolution.packages["web"].digest, expected_digest);
    expected_digest
}

fn write_fake_node_binary(root: &std::path::Path) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let path = root.join("fake-node");
        let arch = rsi_node_runtime::expected_node_arch();
        std::fs::write(
            &path,
            format!("#!/bin/sh\nprintf '{{\"version\":\"22.18.0\",\"arch\":\"{arch}\"}}'\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
    #[cfg(windows)]
    {
        let path = root.join("fake-node.exe");
        std::fs::write(&path, b"stub").unwrap();
        path
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_1_builtin_readonly_standard_never_claims_ready() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let standard_doc = ProfileCatalog::new(paths.clone(), ApplicationCatalogMetadata::default())
        .host(&HostProfileId::new("standard").unwrap())
        .unwrap();
    let running = RunningRsi::boot_host_profile(minimal_composition(paths), &standard_doc)
        .await
        .unwrap();

    let catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    assert!(!catalog.profile_writable);
    assert_eq!(catalog.selected_profile, None);
    assert_eq!(catalog.package_authority, PackageAuthorityAccess::Owner);
    #[cfg(not(feature = "full"))]
    assert_eq!(catalog.edition, HostEdition::Core);
    #[cfg(feature = "full")]
    assert_eq!(catalog.edition, HostEdition::Full);

    let node = catalog
        .items
        .iter()
        .find(|item| item.id == "node-runtime")
        .unwrap();
    assert_eq!(node.configuration.status, ConfigurationStatus::Blocked);
    assert_eq!(
        node.configuration.blocking_reasons,
        vec!["profile.read_only".to_owned()]
    );
    assert_eq!(node.configuration.next_action, NextAction::CopyProfile);

    // No item may ever claim Ready while running built-in read-only standard.
    assert!(
        catalog
            .items
            .iter()
            .all(|item| item.configuration.status != ConfigurationStatus::Ready),
        "built-in read-only profile must never report Ready"
    );

    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_2_and_4_owner_fence_missing_grant_and_stale_running_package_generation() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let canonical_root = temp.path().canonicalize().unwrap();

    // Create a writable user Host Profile copied from standard.
    let catalog_store = ProfileCatalog::new(paths.clone(), ApplicationCatalogMetadata::default());
    let profile_id = HostProfileId::new("writable-test").unwrap();
    let profile_path = catalog_store
        .copy_host(&HostProfileId::new("standard").unwrap(), &profile_id)
        .unwrap();

    // Scenario 4 setup: install local `web` v1, pin a live PackageLease on v1,
    // then install local `web` v2 so PackageStore selects v2 while v1 is still running!
    let store = PackageStore::open(&paths.data().join("packages")).unwrap();
    let v1_digest = install_local_web_package(&store, &canonical_root, "1.0.0-local");
    let v1_lease = store.acquire_exact("web", &v1_digest).unwrap();
    let v2_digest = install_local_web_package(&store, &canonical_root, "2.0.0-local");
    assert_ne!(v1_digest, v2_digest);

    let running = RunningRsi::boot(minimal_composition(paths.clone()), &profile_path)
        .await
        .unwrap();

    // Register a non-owner device.
    let admin = running.device_administration().unwrap();
    let registered = admin.register("ordinary-device").await.unwrap();
    let auth = running.device_authentication().unwrap();
    let device_origin = CallOrigin::Device(auth.authenticate(&registered.token).unwrap());

    // 2a. Without configuration grant, device is explicitly refused (Unauthorized).
    assert!(matches!(
        read_enhancements_catalog(&running, device_origin.clone()).await,
        Err(ApiError::Unauthorized)
    ));

    // 2b. Grant ordinary configuration authority (still NOT PackageMarket owner, and NO leaf grant).
    grant_configuration(&running, &registered.record.id).await;
    let device_catalog = read_enhancements_catalog(&running, device_origin.clone())
        .await
        .unwrap();
    assert_eq!(
        device_catalog.package_authority,
        PackageAuthorityAccess::OwnerOnly
    );
    assert!(
        device_catalog.items.iter().all(|item| item.package.is_none()),
        "non-owner device must never see PackageStore selection or running digests"
    );
    let device_web = device_catalog
        .items
        .iter()
        .find(|item| item.id == "web")
        .unwrap();
    assert_eq!(device_web.configuration.status, ConfigurationStatus::Blocked);
    assert!(
        device_web
            .configuration
            .blocking_reasons
            .iter()
            .any(|r| r == "package_market.owner_only")
    );
    let device_node = device_catalog
        .items
        .iter()
        .find(|item| item.id == "node-runtime")
        .unwrap();
    assert_eq!(device_node.configuration.status, ConfigurationStatus::Blocked);
    assert!(
        device_node
            .configuration
            .blocking_reasons
            .iter()
            .any(|r| r == "auth.missing_grant")
    );
    assert_eq!(device_node.configuration.next_action, NextAction::RequestGrant);

    // 4a. Local owner sees selected v2 (Provenance::Local, NEVER Signed!) while v1 is still leased.
    let owner_catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    assert_eq!(owner_catalog.package_authority, PackageAuthorityAccess::Owner);
    let owner_web = owner_catalog
        .items
        .iter()
        .find(|item| item.id == "web")
        .unwrap();
    let pkg = owner_web.package.as_ref().expect("owner sees web package state");
    assert_eq!(pkg.selected_digest.as_deref(), Some(v2_digest.as_str()));
    assert_eq!(
        pkg.provenance,
        Some(PackageProvenance::Local),
        "local same-name package must never receive Signed/official provenance"
    );
    assert_eq!(pkg.running_digests, vec![v1_digest.clone()]);
    assert!(pkg.pending_restart);
    assert!(owner_web.runtime.restart_required);

    // 4b. Once old generation exits (lease dropped), running_digests clears and pending_restart becomes false.
    drop(v1_lease);
    let after_drop = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    let pkg_after = after_drop
        .items
        .iter()
        .find(|item| item.id == "web")
        .unwrap()
        .package
        .as_ref()
        .unwrap();
    assert_eq!(pkg_after.selected_digest.as_deref(), Some(v2_digest.as_str()));
    assert!(pkg_after.running_digests.is_empty());
    assert!(!pkg_after.pending_restart);

    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invariant_ready_implies_preview_succeeds_and_scenario_3_concurrent_edit_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let canonical_root = temp.path().canonicalize().unwrap();
    let fake_node = write_fake_node_binary(&canonical_root);

    // Create a writable user Host Profile with `node-runtime` explicitly configured (disabled),
    // so enabling `node-runtime` passes preparation once granted.
    let catalog_store = ProfileCatalog::new(paths.clone(), ApplicationCatalogMetadata::default());
    let profile_id = HostProfileId::new("ready-invariant").unwrap();
    let profile_path = catalog_store
        .copy_host(&HostProfileId::new("standard").unwrap(), &profile_id)
        .unwrap();
    let mut source = std::fs::read_to_string(&profile_path).unwrap();
    let escaped_node = fake_node.to_string_lossy().replace('\\', "\\\\");
    source.push_str(&format!(
        "\n[[steps]]\nkind = \"patch\"\ntarget = \"node-runtime\"\nconfig = {{ node = \"{escaped_node}\" }}\n"
    ));
    std::fs::write(&profile_path, &source).unwrap();

    let running = RunningRsi::boot(minimal_composition(paths.clone()), &profile_path)
        .await
        .unwrap();

    // First read without leaf grants: `node-runtime` must be Blocked (`auth.missing_grant`),
    // and we learn its exact Target directly from the catalog.
    let before_grants = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    assert!(before_grants.profile_writable);
    assert_eq!(
        before_grants.selected_profile.as_deref(),
        Some("ready-invariant")
    );
    for item in &before_grants.items {
        if item.configuration.editable_leaf_mode == EditableLeafMode::SingleLeaf
            && item.availability.compiled
            && item.availability.platform_supported
        {
            assert_eq!(item.configuration.status, ConfigurationStatus::Blocked);
            if let (Some(target), Some(proposed)) = (
                item.configuration.target.clone(),
                item.configuration.proposed_enabled,
            ) {
                set_leaf_grant(
                    &running,
                    Grant {
                        principal: Principal::Local,
                        scope: GrantScope::Profile {
                            target,
                            operation: if proposed {
                                ChangeKind::Enable
                            } else {
                                ChangeKind::Disable
                            },
                        },
                    },
                    true,
                )
                .await;
            }
        }
    }

    // Re-read catalog now that leaf grants are in place.
    let after_grants = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();

    // INVARIANT: EVERY item reporting Ready + SingleLeaf MUST succeed when passed
    // immediately to `profile-leaves/preview/4`!
    let mut verified_ready = 0usize;
    let mut node_preview: Option<Preview> = None;
    for item in &after_grants.items {
        if item.configuration.status == ConfigurationStatus::Ready {
            assert_eq!(
                item.configuration.editable_leaf_mode,
                EditableLeafMode::SingleLeaf
            );
            assert!(item.configuration.blocking_reasons.is_empty());
            let target = item.configuration.target.clone().unwrap();
            let proposed = item.configuration.proposed_enabled.unwrap();
            let preview: Preview = call_leaf(
                &running,
                CallOrigin::Local,
                LeafOp::Preview,
                &PreviewRequest {
                    target,
                    change: Change::Enabled { enabled: proposed },
                },
            )
            .await
            .expect("API transport must succeed")
            .expect("Ready item MUST succeed on profile-leaves/preview/4");
            assert_eq!(preview.enabled, proposed);
            if item.id == "node-runtime" {
                node_preview = Some(preview);
            }
            verified_ready += 1;
        }
    }
    assert!(
        verified_ready >= 1,
        "at least node-runtime must be Ready in writable profile with grant + valid node path"
    );
    let preview = node_preview.expect("node-runtime must have produced a Ready preview");

    // Scenario 3: concurrent external edit on `host.profile.toml` after preview
    // causes `profile-leaves/commit/4` to return `Failure::Conflict` without overwriting!
    let mut concurrent = std::fs::read_to_string(&profile_path).unwrap();
    concurrent.push_str("\n# concurrent external edit\n");
    std::fs::write(&profile_path, &concurrent).unwrap();

    let commit_result: Result<rsi_configuration_api::leaf::ChangeResult, Failure> = call_leaf(
        &running,
        CallOrigin::Local,
        LeafOp::Commit,
        &Commit {
            host_epoch: preview.host_epoch.clone(),
            target: preview.target.clone(),
            change: Change::Enabled {
                enabled: preview.enabled,
            },
            digest: preview.digest.clone(),
        },
    )
    .await
    .expect("commit transport succeeds with domain Failure::Conflict");
    assert_eq!(commit_result.unwrap_err(), Failure::Conflict);
    assert_eq!(
        std::fs::read_to_string(&profile_path).unwrap(),
        concurrent,
        "conflicting commit must not overwrite concurrent profile edit"
    );

    assert!(running.shutdown().await.is_clean());
}
