//! Acceptance and regression tests for `enhancements/catalog/1`.
//! - `Ready => profile-leaves/preview/4 succeeds` invariant
//! - Scenario 1: built-in read-only `standard` Host Profile
//! - Scenario 2: under-authorized / non-owner device (`PackageMarket` fence + missing leaf grant)
//! - Scenario 3: concurrent Profile source edit after preview -> `Failure::Conflict`
//! - Scenario 4: read-only package observation, lock contention matrix, corrupt manifest, legal 65B repository + >2^53 sequence, stale leases
//! - Scenario 5: corrupt/unreadable selected profile reports `profile_writable = false` consistently
//! - Scenario 6: Linux Full factory-identity runtime attribution (Browser pool-only vs partial, custom LSP, direct/shared/null Program)
//! - Scenario 7: cancelled catalog reads do not starve live `profile-leaves/preview/4` edits

#![cfg(any(unix, windows))]

use rsi::{
    ApplicationCatalogMetadata, HostProfileId, ProfileCatalog, RunningRsi, StandardComposition,
};
use rsi_api_protocol::{ApiError, ApiOutput, ByteBudget, CallOrigin, OperationSpec};
use rsi_configuration_api::enhancements::{
    ConfigurationStatus, EditableLeafMode, EnhancementCatalog, HostEdition, NextAction,
    ObservedState, Operation as EnhancementsOp, PackageAuthorityAccess, PackageProvenance,
};
use rsi_configuration_api::leaf::{
    Change, ChangeKind, Commit, Failure, Grant, GrantScope, Grants, Operation as LeafOp, Preview,
    PreviewRequest, Principal, Reply, SetGrant,
};
use rsi_host::HostPaths;
use rsi_packages::{
    Export, ExportKind, FileRecord, InstallSource, Manifest, PackageStore, Provenance,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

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

fn copy_standard(paths: &HostPaths, name: &str) -> PathBuf {
    ProfileCatalog::new(paths.clone(), ApplicationCatalogMetadata::default())
        .copy_host(
            &HostProfileId::new("standard").unwrap(),
            &HostProfileId::new(name).unwrap(),
        )
        .unwrap()
}

fn append_steps(path: &Path, steps: std::fmt::Arguments<'_>) {
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_fmt(steps)
        .unwrap();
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

fn install_local_web_package(
    store: &PackageStore,
    temp_root: &std::path::Path,
    version: &str,
) -> String {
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

fn assert_standard_node_modes(catalog: &EnhancementCatalog) {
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
    assert_eq!(node.runtime.observed_state, ObservedState::Disabled);
    assert!(node.availability.missing_runtime_config);
    let program = catalog.items.iter().find(|i| i.id == "program").unwrap();
    assert_eq!(program.runtime.observed_state, ObservedState::Active);
    assert!(!program.availability.missing_runtime_config);
    assert_eq!(program.configuration.next_action, NextAction::CopyProfile);
    assert!(
        program.configuration.guidance_steps.is_empty(),
        "{:?}",
        program.configuration.guidance_steps
    );
    assert_eq!(
        node.configuration.guidance_steps,
        ["configure_node_runtime_path"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_1_builtin_readonly_standard_never_claims_ready_and_leaves_empty_packages_dir_untouched()
 {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    // Pre-create an empty private (`0o700`) `data/packages` directory; read-only catalog
    // inspection MUST NOT create `writer.lock`, `objects/`, or `leases/`.
    let packages_dir = paths.data().join("packages");
    std::fs::create_dir_all(&packages_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&packages_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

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
    assert_eq!(catalog.package_unavailable_reason, None);
    #[cfg(not(feature = "full"))]
    assert_eq!(catalog.edition, HostEdition::Core);
    #[cfg(feature = "full")]
    assert_eq!(catalog.edition, HostEdition::Full);

    let entries: Vec<_> = std::fs::read_dir(&packages_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(
        entries.is_empty(),
        "read-only enhancements/catalog/1 must not create store state in empty data/packages, found: {entries:?}"
    );

    assert_standard_node_modes(&catalog);

    let settings = running.settings_access().unwrap();
    for (id, namespace, field) in [
        ("auto-review", "rsi.auto-review", "enabled"),
        ("session-search", "rsi.history", "agent_search_enabled"),
    ] {
        let row = catalog.items.iter().find(|item| item.id == id).unwrap();
        assert_eq!(
            row.configuration.editable_leaf_mode,
            EditableLeafMode::LiveSetting
        );
        assert_eq!(row.configuration.next_action, NextAction::OpenSettings);
        assert_eq!(row.runtime.observed_state, ObservedState::Disabled);
        let initial = settings.read(namespace).await.unwrap();
        let enabled = settings
            .set_fields(
                namespace,
                &initial.version(),
                None,
                [(field.to_owned(), serde_json::Value::Bool(true))]
                    .into_iter()
                    .collect(),
            )
            .await
            .unwrap();
        let active = read_enhancements_catalog(&running, CallOrigin::Local)
            .await
            .unwrap();
        let active = active.items.iter().find(|item| item.id == id).unwrap();
        assert_eq!(active.runtime.observed_state, ObservedState::Active);
        assert!(!active.runtime.restart_required);
        settings.clear(namespace, &enabled.version()).await.unwrap();
        let disabled = read_enhancements_catalog(&running, CallOrigin::Local)
            .await
            .unwrap();
        assert_eq!(
            disabled.items.iter().find(|item| item.id == id).unwrap(),
            row
        );
    }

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

async fn assert_device_catalog_access(running: &RunningRsi) {
    let admin = running.device_administration().unwrap();
    let registered = admin.register("ordinary-device").await.unwrap();
    let auth = running.device_authentication().unwrap();
    let device_origin = CallOrigin::Device(auth.authenticate(&registered.token).unwrap());

    // 2a. Without configuration grant, device is explicitly refused (Unauthorized).
    assert!(matches!(
        read_enhancements_catalog(running, device_origin.clone()).await,
        Err(ApiError::Unauthorized)
    ));

    // 2b. Grant ordinary configuration authority (NOT PackageMarket owner, NO leaf grant).
    grant_configuration(running, &registered.record.id).await;
    let device_catalog = read_enhancements_catalog(running, device_origin)
        .await
        .unwrap();
    assert_eq!(
        device_catalog.package_authority,
        PackageAuthorityAccess::OwnerOnly
    );
    assert!(
        device_catalog
            .items
            .iter()
            .all(|item| item.package.is_none()),
        "non-owner device must never see PackageStore selection or leased digests"
    );
    let device_web = device_catalog
        .items
        .iter()
        .find(|item| item.id == "web")
        .unwrap();
    assert_eq!(
        device_web.configuration.status,
        ConfigurationStatus::Blocked
    );
    assert_eq!(
        device_web.runtime.observed_state,
        ObservedState::Unknown,
        "non-owner device must see Unknown rather than claiming Absent"
    );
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
    assert_eq!(
        device_node.configuration.status,
        ConfigurationStatus::Blocked
    );
    assert!(
        device_node
            .configuration
            .blocking_reasons
            .iter()
            .any(|r| r == "auth.missing_grant")
    );
    assert_eq!(
        device_node.configuration.next_action,
        NextAction::RequestGrant
    );
}

async fn assert_busy_catalog(running: &RunningRsi, packages_dir: &Path) {
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(packages_dir.join("writer.lock"))
        .unwrap();
    for acquire in [std::fs::File::lock_shared, std::fs::File::lock] {
        acquire(&lock).unwrap();
        let busy = read_enhancements_catalog(running, CallOrigin::Local)
            .await
            .unwrap();
        lock.unlock().unwrap();
        assert_eq!(busy.package_authority, PackageAuthorityAccess::Unavailable);
        assert_eq!(
            busy.package_unavailable_reason.as_deref(),
            Some("package_store.busy")
        );
        let web = busy.items.iter().find(|i| i.id == "web").unwrap();
        assert!(web.package.is_none());
        assert_eq!(web.runtime.observed_state, ObservedState::Unknown);
        assert!(busy.profile_writable);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_2_and_4_owner_fence_lock_contention_matrix_and_honest_package_leases() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let canonical_root = temp.path().canonicalize().unwrap();

    let profile_path = copy_standard(&paths, "writable-test");

    // Install local `web` v1, pin a live PackageLease on v1, then install local `web` v2.
    let packages_dir = paths.data().join("packages");
    let store = PackageStore::open(&packages_dir).unwrap();
    let v1_digest = install_local_web_package(&store, &canonical_root, "1.0.0-local");
    let v1_lease = store.acquire_exact("web", &v1_digest).unwrap();
    let v2_digest = install_local_web_package(&store, &canonical_root, "2.0.0-local");
    assert_ne!(v1_digest, v2_digest);

    let running = RunningRsi::boot(minimal_composition(paths), &profile_path)
        .await
        .unwrap();

    assert_device_catalog_access(&running).await;

    // 4a. Local owner sees selected v2 (Provenance::Local) + leased v1 (`stale_lease_present = true`)
    // without fabricating runtime `Active` or Host `restart_required` from a disk lease alone.
    let owner_catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    assert_eq!(
        owner_catalog.package_authority,
        PackageAuthorityAccess::Owner
    );
    let owner_web = owner_catalog
        .items
        .iter()
        .find(|item| item.id == "web")
        .unwrap();
    let pkg = owner_web
        .package
        .as_ref()
        .expect("owner sees web package state");
    assert_eq!(pkg.selected_digest.as_deref(), Some(v2_digest.as_str()));
    assert_eq!(pkg.provenance, Some(PackageProvenance::Local));
    assert_eq!(pkg.leased_digests, std::slice::from_ref(&v1_digest));
    assert!(!pkg.leased_digests_truncated);
    assert!(pkg.stale_lease_present);
    assert_eq!(owner_web.runtime.observed_state, ObservedState::Unknown);
    assert!(!owner_web.runtime.restart_required);

    assert_busy_catalog(&running, &packages_dir).await;

    // 4c. Corrupt leased object manifest must surface `Unavailable` (`package_store.unreadable`),
    // never silently dropping the held lease.
    let v1_manifest_path = packages_dir
        .join("objects")
        .join(&v1_digest)
        .join("manifest.json");
    let orig_manifest = std::fs::read(&v1_manifest_path).unwrap();
    std::fs::write(&v1_manifest_path, b"corrupt-manifest").unwrap();
    let corrupt_catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    assert_eq!(
        corrupt_catalog.package_authority,
        PackageAuthorityAccess::Unavailable
    );
    assert_eq!(
        corrupt_catalog.package_unavailable_reason.as_deref(),
        Some("package_store.unreadable")
    );
    std::fs::write(&v1_manifest_path, orig_manifest).unwrap();

    // 4d. Once old lease exits, `leased_digests` clears and `stale_lease_present` becomes false.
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
    assert_eq!(
        pkg_after.selected_digest.as_deref(),
        Some(v2_digest.as_str())
    );
    assert!(pkg_after.leased_digests.is_empty());
    assert!(!pkg_after.stale_lease_present);

    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legal_65_byte_repository_authority_and_large_sequence_serialize_losslessly() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let packages_dir = paths.data().join("packages");
    std::fs::create_dir_all(packages_dir.join("objects")).unwrap();
    std::fs::create_dir_all(packages_dir.join("leases")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for dir in [
            packages_dir.clone(),
            packages_dir.join("objects"),
            packages_dir.join("leases"),
        ] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    let repo_65 = format!("packages.{}", "a".repeat(56));
    assert_eq!(repo_65.len(), 65);
    let large_seq: u64 = 9_007_199_254_740_993; // 2^53 + 1
    let digest = "a".repeat(64);
    let index_digest = "b".repeat(64);
    let resolution = rsi_packages::Resolution {
        format: 1,
        packages: BTreeMap::from([(
            "web".into(),
            rsi_packages::Selection {
                digest,
                provenance: Provenance::Signed {
                    repository: repo_65.clone(),
                    sequence: large_seq,
                    payload: index_digest.clone(),
                },
            },
        )]),
        trust: BTreeMap::from([(
            repo_65.clone(),
            rsi_packages::TrustReceipt {
                repository: repo_65.clone(),
                sequence: large_seq,
                digest: index_digest,
            },
        )]),
    };
    std::fs::write(
        packages_dir.join("resolution.json"),
        serde_json::to_vec(&resolution).unwrap(),
    )
    .unwrap();

    let standard_doc = ProfileCatalog::new(paths.clone(), ApplicationCatalogMetadata::default())
        .host(&HostProfileId::new("standard").unwrap())
        .unwrap();
    let running = RunningRsi::boot_host_profile(minimal_composition(paths), &standard_doc)
        .await
        .unwrap();

    let catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    assert_eq!(catalog.package_authority, PackageAuthorityAccess::Owner);
    let web_pkg = catalog
        .items
        .iter()
        .find(|i| i.id == "web")
        .unwrap()
        .package
        .as_ref()
        .unwrap();
    assert_eq!(
        web_pkg.provenance,
        Some(PackageProvenance::Signed {
            repository: repo_65,
            sequence: "9007199254740993".into(),
        })
    );
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_5_corrupt_selected_profile_never_advertises_profile_writable() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);

    let profile_path = copy_standard(&paths, "corrupt-after-boot");

    let running = RunningRsi::boot(minimal_composition(paths), &profile_path)
        .await
        .unwrap();

    // Corrupt the selected Host Profile document on disk after boot.
    std::fs::write(&profile_path, "format = [unclosed").unwrap();

    let catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();
    assert!(
        !catalog.profile_writable,
        "unreadable selected profile must NEVER advertise profile_writable=true"
    );
    assert_eq!(catalog.selected_profile, None);

    let node = catalog
        .items
        .iter()
        .find(|i| i.id == "node-runtime")
        .unwrap();
    assert_eq!(node.configuration.status, ConfigurationStatus::Blocked);
    assert_eq!(
        node.configuration.blocking_reasons,
        vec!["leaf.source_unavailable".to_owned()]
    );

    #[cfg(feature = "full")]
    {
        let lsp = catalog.items.iter().find(|i| i.id == "lsp").unwrap();
        assert_eq!(lsp.configuration.status, ConfigurationStatus::Blocked);
        assert_eq!(
            lsp.configuration.blocking_reasons,
            vec!["leaf.source_unavailable".to_owned()]
        );
    }

    assert!(running.shutdown().await.is_clean());
}

async fn grant_and_preview_ready_profiles(running: &RunningRsi) -> Preview {
    let before_grants = read_enhancements_catalog(running, CallOrigin::Local)
        .await
        .unwrap();
    assert!(before_grants.profile_writable);
    assert_eq!(
        before_grants.selected_profile.as_deref(),
        Some("ready-invariant")
    );
    // `node-runtime` already has valid config -> `missing_runtime_config` is false even while disabled!
    let node_before = before_grants
        .items
        .iter()
        .find(|i| i.id == "node-runtime")
        .unwrap();
    assert!(!node_before.availability.missing_runtime_config);

    for item in before_grants.items {
        if item.configuration.editable_leaf_mode == EditableLeafMode::SingleLeaf
            && item.availability.compiled
            && item.availability.platform_supported
        {
            assert_eq!(item.configuration.status, ConfigurationStatus::Blocked);
            if let (Some(target), Some(proposed)) = (
                item.configuration.target,
                item.configuration.proposed_enabled,
            ) {
                set_leaf_grant(
                    running,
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

    let after_grants = read_enhancements_catalog(running, CallOrigin::Local)
        .await
        .unwrap();

    // INVARIANT: EVERY item reporting Ready + SingleLeaf MUST succeed on `profile-leaves/preview/4`.
    let mut node_preview: Option<Preview> = None;
    for item in after_grants.items {
        if item.configuration.status == ConfigurationStatus::Ready {
            assert_eq!(
                item.configuration.editable_leaf_mode,
                EditableLeafMode::SingleLeaf
            );
            assert!(item.configuration.blocking_reasons.is_empty());
            let target = item.configuration.target.unwrap();
            let proposed = item.configuration.proposed_enabled.unwrap();
            let preview: Preview = call_leaf(
                running,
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
        }
    }
    node_preview.expect("node-runtime must have produced a Ready preview")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invariant_ready_implies_preview_succeeds_scenario_3_conflict_and_cancelled_reads() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let canonical_root = temp.path().canonicalize().unwrap();
    let fake_node = write_fake_node_binary(&canonical_root);

    let profile_path = copy_standard(&paths, "ready-invariant");
    let escaped_node = fake_node.to_string_lossy().replace('\\', "\\\\");
    append_steps(
        &profile_path,
        format_args!(
            "\n[[steps]]\nkind = \"patch\"\ntarget = \"node-runtime\"\nconfig = {{ node = \"{escaped_node}\" }}\n"
        ),
    );

    let running = RunningRsi::boot(minimal_composition(paths), &profile_path)
        .await
        .unwrap();

    let preview = grant_and_preview_ready_profiles(&running).await;

    // Invocation starts the owned read before returning its waiter.
    let start_read = || {
        let call = EnhancementsOp::Catalog.spec().call();
        let read = running
            .api_dispatch()
            .unwrap()
            .admit(&call, CallOrigin::Local)
            .unwrap();
        let input = read.input_budget().copy(b"{}").unwrap();
        read.invoke(input)
    };
    drop([start_read(), start_read()]);
    let after_cancel: Preview = call_leaf(
        &running,
        CallOrigin::Local,
        LeafOp::Preview,
        &PreviewRequest {
            target: preview.target.clone(),
            change: Change::Enabled {
                enabled: preview.enabled,
            },
        },
    )
    .await
    .expect("cancelled catalog reads must not reject live edits with Capacity")
    .expect("preview succeeds after cancelled reads");
    assert_eq!(after_cancel.digest, preview.digest);

    // Scenario 3: concurrent external edit after preview -> `Failure::Conflict`.
    let mut concurrent = std::fs::read_to_string(&profile_path).unwrap();
    concurrent.push_str("\n# concurrent external edit\n");
    std::fs::write(&profile_path, &concurrent).unwrap();

    let commit_result: Result<rsi_configuration_api::leaf::ChangeResult, Failure> = call_leaf(
        &running,
        CallOrigin::Local,
        LeafOp::Commit,
        &Commit {
            host_epoch: preview.host_epoch,
            target: preview.target.clone(),
            change: Change::Enabled {
                enabled: preview.enabled,
            },
            digest: preview.digest,
        },
    )
    .await
    .expect("commit transport succeeds with domain Failure::Conflict");
    assert_eq!(commit_result.unwrap_err(), Failure::Conflict);
    assert_eq!(std::fs::read_to_string(&profile_path).unwrap(), concurrent);

    assert!(running.shutdown().await.is_clean());
}

#[cfg(all(feature = "full", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_6_full_linux_browser_pool_exclusion_and_direct_program_diagnosis() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let canonical_root = temp.path().canonicalize().unwrap();
    let fake_node = write_fake_node_binary(&canonical_root);
    let escaped_node = fake_node.to_string_lossy().replace('\\', "\\\\");

    // 6a. Default Full copy of `standard`: `rsi-browser-runtime-pool` is Active,
    // `session-browser` and `session-browser-ui` are disabled, LSP is absent,
    // `program-runtime` is direct-configured and active while shared `node-runtime` stays disabled!
    let profile_path = copy_standard(&paths, "full-runtime-check");
    append_steps(
        &profile_path,
        format_args!(
            "\n[[steps]]\nkind = \"patch\"\ntarget = \"program-runtime\"\nconfig = {{ node = \"{escaped_node}\" }}\n\
         \n[[steps]]\nkind = \"patch\"\ntarget = \"program-runtime\"\nenabled = true\n"
        ),
    );

    let running = RunningRsi::boot(minimal_composition(paths), &profile_path)
        .await
        .unwrap();

    let catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();

    // Browser MUST be Disabled (NOT Active when only `rsi-browser-runtime-pool` is active).
    let browser = catalog.items.iter().find(|i| i.id == "browser").unwrap();
    assert_eq!(browser.runtime.desired_enabled, Some(false));
    assert_eq!(browser.runtime.observed_state, ObservedState::Disabled);
    assert_eq!(
        browser.configuration.next_action,
        NextAction::FollowGuidedSteps
    );
    assert_eq!(
        browser.configuration.guidance_steps,
        [
            "enable_leaf:session-browser",
            "enable_leaf:session-browser-ui",
            "restart_host_if_required"
        ]
    );

    // LSP is not in `standard` -> MUST report Absent (NOT Disabled).
    let lsp = catalog.items.iter().find(|i| i.id == "lsp").unwrap();
    assert_eq!(lsp.runtime.desired_enabled, Some(false));
    assert_eq!(lsp.runtime.observed_state, ObservedState::Absent);

    // Direct-configured active Program with shared `node-runtime` disabled MUST NOT claim missing_runtime_config!
    let program = catalog.items.iter().find(|i| i.id == "program").unwrap();
    assert!(program.availability.requires_node_runtime);
    assert!(
        !program.availability.missing_runtime_config,
        "working direct-configured Program must report missing_runtime_config=false"
    );
    assert_eq!(program.runtime.observed_state, ObservedState::Active);
    assert_eq!(program.configuration.proposed_enabled, Some(false));
    assert!(
        !program
            .configuration
            .guidance_steps
            .iter()
            .any(|step| step.starts_with("enable_leaf:")),
        "disabling an active leaf must not show enable_leaf guidance"
    );

    assert!(running.shutdown().await.is_clean());
}

#[cfg(all(feature = "full", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_6b_full_linux_partial_browser_custom_lsp_and_shared_program_modes() {
    let temp = tempfile::tempdir().unwrap();
    let paths = canonical_temp_paths(&temp);
    let canonical_root = temp.path().canonicalize().unwrap();
    let fake_node = write_fake_node_binary(&canonical_root);
    let escaped_node = fake_node.to_string_lossy().replace('\\', "\\\\");

    let profile_path = copy_standard(&paths, "full-modes-check");
    append_steps(
        &profile_path,
        format_args!(
            "\n[[steps]]\nkind = \"patch\"\ntarget = \"node-runtime\"\nconfig = {{ node = \"{escaped_node}\" }}\n\
         \n[[steps]]\nkind = \"patch\"\ntarget = \"program-runtime\"\nenabled = false\n\n[[steps]]\nkind = \"patch\"\ntarget = \"program-runtime\"\nconfig = {{ shared_node_runtime = true }}\n\
         \n[[steps]]\nkind = \"patch\"\ntarget = \"session-browser\"\nenabled = true\n\
         \n[[steps]]\nkind = \"plugin\"\nid = \"my-custom-lsp\"\nplugin = \"rsi.lsp\"\n\
         \n[steps.config]\nprogram = \"/bin/true\"\narguments = []\nenvironment = {{}}\nlanguages = {{ \".rs\" = \"rust\" }}\ninitialization_options = {{}}\nconfiguration = {{}}\n"
        ),
    );

    let running = RunningRsi::boot(minimal_composition(paths), &profile_path)
        .await
        .unwrap();

    let catalog = read_enhancements_catalog(&running, CallOrigin::Local)
        .await
        .unwrap();

    // `session-browser` was enabled with unconfigured `null` config (fails bootstrap while
    // `rsi-browser-runtime-pool` stays Active) -> MUST report Pending, NOT Active!
    let browser = catalog.items.iter().find(|i| i.id == "browser").unwrap();
    assert_eq!(browser.runtime.desired_enabled, Some(true));
    assert_ne!(browser.runtime.observed_state, ObservedState::Active);

    // Custom LSP instance `my-custom-lsp` (`rsi.lsp` active without `rsi.lsp.ui`) -> Partial!
    let lsp = catalog.items.iter().find(|i| i.id == "lsp").unwrap();
    assert_eq!(lsp.runtime.desired_enabled, Some(true));
    assert_eq!(lsp.runtime.observed_state, ObservedState::Partial);

    let program = catalog.items.iter().find(|i| i.id == "program").unwrap();
    assert!(!program.availability.missing_runtime_config);
    assert!(
        program
            .configuration
            .guidance_steps
            .iter()
            .any(|step| step == "enable_leaf:node-runtime"),
        "expected shared Program guidance to mention enabling node-runtime, got {:?}",
        program.configuration.guidance_steps
    );

    assert!(running.shutdown().await.is_clean());
}
