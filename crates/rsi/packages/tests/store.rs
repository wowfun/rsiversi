use rsi_packages::*;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;

mod support;
use support::temporary_root;

#[test]
fn concurrent_first_open_admits_every_source_builder() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                start.wait();
                PackageStore::open(&path).unwrap();
            });
        }
    });
    assert!(path.join("objects").is_dir());
    assert!(path.join("leases").is_dir());
    assert!(!path.join("resolution.json").exists());
}

#[cfg(unix)]
#[test]
fn first_open_never_follows_a_link_to_an_existing_private_directory() {
    let root = temporary_root();
    let target = temporary_root();
    std::os::unix::fs::symlink(target.path(), root.path().join("objects")).unwrap();
    assert!(PackageStore::open(root.path()).is_err());
    assert!(target.path().read_dir().unwrap().next().is_none());
}

fn mark_resolution(path: &std::path::Path) -> std::time::SystemTime {
    let checkpoint = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(checkpoint)
        .unwrap();
    checkpoint
}

fn source(root: &std::path::Path, name: &str, bytes: &[u8]) -> InstallSource {
    let directory = root.join(format!("input-{name}-{}", bytes.len()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("application.toml"), bytes).unwrap();
    let manifest = Manifest {
        format: 2,
        name: name.into(),
        version: "1".into(),
        target: "portable".into(),
        edition: None,
        capabilities: None,
        dependencies: vec![],
        requires: vec![],
        files: vec![FileRecord {
            path: "application.toml".into(),
            bytes: bytes.len() as u64,
            digest: hex::encode(Sha256::digest(bytes)),
            executable: false,
        }],
        exports: BTreeMap::from([(
            "main".into(),
            Export {
                kind: ExportKind::ApplicationProfile,
                path: "application.toml".into(),
                index_digest: None,
            },
        )]),
    };
    InstallSource {
        directory,
        manifest: serde_json::to_vec(&manifest).unwrap(),
        provenance: Provenance::Local,
    }
}

#[test]
fn a_published_package_reopens_with_both_exports_in_the_same_nested_directory() {
    let root = temporary_root();
    let store_path = root.path().join("packages");
    let mut input = source(root.path(), "nested", b"first");
    let mut manifest = Manifest::parse(&input.manifest).unwrap();
    std::fs::create_dir(input.directory.join("profiles")).unwrap();
    let first = "profiles/first.toml";
    let second = "profiles/second.toml";
    std::fs::rename(
        input.directory.join("application.toml"),
        input.directory.join(first),
    )
    .unwrap();
    std::fs::write(input.directory.join(second), b"other").unwrap();
    manifest.files[0].path = first.into();
    manifest.files.push(FileRecord {
        path: second.into(),
        bytes: 5,
        digest: hex::encode(Sha256::digest(b"other")),
        executable: false,
    });
    manifest.exports.get_mut("main").unwrap().path = first.into();
    manifest.exports.insert(
        "other".into(),
        Export {
            kind: ExportKind::ApplicationProfile,
            path: second.into(),
            index_digest: None,
        },
    );
    input.manifest = serde_json::to_vec(&manifest).unwrap();
    PackageStore::open(&store_path)
        .unwrap()
        .install(&[input], &[], &[], "portable")
        .unwrap();
    let store = PackageStore::open(&store_path).unwrap();
    let lease = store.acquire("nested").unwrap();
    for (name, expected) in [("main", b"first"), ("other", b"other")] {
        let path = lease.export(name, ExportKind::ApplicationProfile).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), expected);
    }
}

#[test]
fn unrelated_installs_and_rejected_publications_leave_retired_objects_for_gc() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let install =
        |name, bytes| store.install(&[source(root.path(), name, bytes)], &[], &[], "portable");
    let retired = install("web", b"old").unwrap().packages["web"]
        .digest
        .clone();
    install("web", b"new").unwrap();
    install("side", b"side").unwrap();
    let object = root.path().join("packages/objects").join(&retired);
    assert!(
        object.is_dir(),
        "an unrelated publication collected a reusable generation"
    );
    let failed = store.install_checked(
        &[source(root.path(), "side", b"rejected")],
        &[],
        &[],
        "portable",
        || Err(Error::Invalid("cancelled".into())),
    );
    assert!(failed.is_err());
    assert_eq!(store.collect().unwrap(), [retired]);
}

#[test]
fn object_pressure_reclaims_retired_generations_and_keeps_pinned_bytes() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages"))
        .unwrap()
        .with_object_limit_for_testing(256);
    let batch = |generation| {
        (0..128)
            .map(|n| source(root.path(), &format!("p-{n}"), &[generation]))
            .collect::<Vec<_>>()
    };
    let initial = store.install(&batch(1), &[], &[], "portable").unwrap();
    let held = store.acquire("p-0").unwrap();
    store.install(&batch(2), &[], &[], "portable").unwrap();
    let objects = root.path().join("packages/objects");
    assert!(objects.join(&initial.packages["p-1"].digest).exists());
    store
        .install(
            &[source(root.path(), "p-1", b"third")],
            &[],
            &[],
            "portable",
        )
        .unwrap();
    assert_eq!(
        initial
            .packages
            .values()
            .filter(|entry| !objects.join(&entry.digest).exists())
            .count(),
        1,
        "one free slot suffices"
    );
    assert_eq!(
        std::fs::read(held.export("main", ExportKind::ApplicationProfile).unwrap()).unwrap(),
        [1]
    );
}

#[test]
fn impossible_byte_reservation_preserves_retired_objects_and_rejects_before_copying() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let retired = store
        .install(&[source(root.path(), "web", b"one")], &[], &[], "portable")
        .unwrap();
    store
        .install(&[source(root.path(), "web", b"two")], &[], &[], "portable")
        .unwrap();
    let mut full = source(root.path(), "full", b"");
    let mut manifest = Manifest::parse(&full.manifest).unwrap();
    let file = manifest.files[0].clone();
    for i in 1..4 {
        manifest.files.push(FileRecord {
            path: format!("part-{i}"),
            ..file.clone()
        });
    }
    for file in &mut manifest.files {
        file.bytes = MAX_FILE_BYTES;
    }
    full.manifest = serde_json::to_vec(&manifest).unwrap();
    let error = store.install(&[full], &[], &[], "portable").unwrap_err();
    assert!(
        error.to_string().contains("installed object capacity"),
        "{error}"
    );
    assert_eq!(
        store.collect().unwrap(),
        [retired.packages["web"].digest.clone()]
    );
}

#[test]
fn reselection_reuses_a_verified_object_and_repairs_a_damaged_unleased_one() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    let first = source(root.path(), "app", b"original");
    let install = || store.install(std::slice::from_ref(&first), &[], &[], "portable");
    let installed = install().unwrap();
    let digest = &installed.packages["app"].digest;
    let resolution = path.join("resolution.json");
    let checkpoint = mark_resolution(&resolution);
    assert_eq!(&install().unwrap().packages["app"].digest, digest);
    assert_eq!(
        std::fs::metadata(resolution).unwrap().modified().unwrap(),
        checkpoint
    );
    let content = path
        .join("objects")
        .join(digest)
        .join("content/application.toml");
    store.uninstall(&["app".into()]).unwrap();
    std::fs::remove_file(first.directory.join("application.toml")).unwrap();
    assert_eq!(&install().unwrap().packages["app"].digest, digest);
    store.uninstall(&["app".into()]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&content, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::write(&content, b"tampered").unwrap();
    std::fs::write(first.directory.join("application.toml"), b"original").unwrap();
    install().unwrap();
    assert_eq!(std::fs::read(content).unwrap(), b"original");
}

#[test]
fn profiles_retain_independent_versions_and_their_dependencies_through_restart_and_gc() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    let install = |bytes: &[u8]| {
        let dependency = source(root.path(), "runtime", bytes);
        let digest = hex::encode(Sha256::digest(&dependency.manifest));
        let mut package = source(root.path(), "extension", bytes);
        let mut manifest = Manifest::parse(&package.manifest).unwrap();
        manifest.dependencies.push(Dependency {
            name: "runtime".into(),
            digest: digest.clone(),
        });
        package.manifest = serde_json::to_vec(&manifest).unwrap();
        let result = store
            .install(&[dependency, package], &[], &[], "portable")
            .unwrap();
        (result.packages["extension"].digest.clone(), digest)
    };
    let (first, first_runtime) = install(b"one");
    let held = store.acquire_for_process("extension", &first).unwrap();
    let (second, second_runtime) = install(b"second");
    let a = BTreeMap::from([(first.clone(), "extension".into())]);
    let b = BTreeMap::from([(second.clone(), "extension".into())]);
    store
        .replace_profile_roots("one", &BTreeMap::new(), &a)
        .unwrap();
    store
        .replace_profile_roots("two", &BTreeMap::new(), &b)
        .unwrap();
    let reader = std::fs::File::open(path.join("writer.lock")).unwrap();
    reader.lock_shared().unwrap();
    store.replace_profile_roots("one", &a, &a).unwrap();
    assert!(matches!(
        store.replace_profile_roots("one", &b, &b),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        store.replace_profile_roots("one", &a, &b),
        Err(Error::Busy)
    ));
    drop(reader);
    drop(held);
    drop(store);
    let store = PackageStore::open(&path).unwrap();
    store
        .uninstall(&["extension".into(), "runtime".into()])
        .unwrap();
    assert!(store.collect().unwrap().is_empty());
    assert_eq!(store.profile_roots("one").unwrap(), a);
    assert!(
        store
            .replace_profile_roots("one", &BTreeMap::new(), &b)
            .is_err()
    );
    assert!(
        store
            .replace_profile_roots(
                "two",
                &b,
                &BTreeMap::from([("f".repeat(64), "extension".into())])
            )
            .is_err()
    );
    store
        .replace_profile_roots("one", &a, &BTreeMap::new())
        .unwrap();
    let mut reclaimed = store.collect().unwrap();
    reclaimed.sort();
    let mut expected = vec![first, first_runtime];
    expected.sort();
    assert_eq!(reclaimed, expected);
    assert_eq!(store.profile_roots("two").unwrap(), b);
    store
        .replace_profile_roots("two", &b, &BTreeMap::new())
        .unwrap();
    let mut reclaimed = store.collect().unwrap();
    reclaimed.sort();
    let mut expected = vec![second, second_runtime];
    expected.sort();
    assert_eq!(reclaimed, expected);
    drop(store);
    let store = PackageStore::open(&path).unwrap();
    assert!(store.resolution().unwrap().packages.is_empty());
    assert!(store.profile_roots("two").unwrap().is_empty());
    for document in ["resolution.json", "profile-roots.json"] {
        assert!(!path.join(document).try_exists().unwrap(), "{document}");
    }
}

#[test]
fn candidate_leases_survive_gc_and_handoff_without_persisting_staging() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("store")).unwrap();
    let global = store
        .install(
            &[source(root.path(), "runtime", b"shared")],
            &[],
            &[],
            "portable",
        )
        .unwrap();
    let input = |bytes: &[u8]| {
        let private = source(root.path(), "private", bytes);
        let mut plugin = source(root.path(), "extension", bytes);
        let mut manifest = Manifest::parse(&plugin.manifest).unwrap();
        manifest.dependencies = vec![
            Dependency {
                name: "private".into(),
                digest: hex::encode(Sha256::digest(&private.manifest)),
            },
            Dependency {
                name: "runtime".into(),
                digest: global.packages["runtime"].digest.clone(),
            },
        ];
        plugin.manifest = serde_json::to_vec(&manifest).unwrap();
        vec![private, plugin]
    };
    let first = store
        .stage_for_process("one", &input(b"first"), &[], "portable", || Ok(()))
        .unwrap();
    let same = store
        .stage_for_process("one", &input(b"first"), &[], "portable", || Ok(()))
        .unwrap();
    let digest = &first.packages["extension"];
    assert!(std::sync::Arc::ptr_eq(
        &first.leases[digest],
        &same.leases[digest]
    ));
    assert_eq!(first.leases.len(), 1);
    assert!(store.profile_roots("one").unwrap().is_empty());
    assert!(store.profile_roots("two").unwrap().is_empty());
    assert_eq!(store.resolution().unwrap().packages, global.packages);
    assert!(store.collect().unwrap().is_empty());
    let roots = BTreeMap::from([(digest.clone(), "extension".into())]);
    store
        .replace_profile_roots("one", &BTreeMap::new(), &roots)
        .unwrap();
    drop(first);
    drop(same);
    assert!(store.collect().unwrap().is_empty());
    let candidate = store
        .stage_for_process("one", &input(b"next"), &[], "portable", || Ok(()))
        .unwrap();
    let discarded = candidate.packages.clone();
    assert!(store.collect().unwrap().is_empty());
    drop(candidate);
    let freed = store.collect().unwrap();
    assert!(discarded.values().all(|digest| freed.contains(digest)));
    assert!(
        store
            .stage_for_process("one", &input(b"cancel"), &[], "portable", || Err(
                Error::Invalid("cancelled".into())
            ))
            .is_err()
    );
    assert_eq!(store.profile_roots("one").unwrap(), roots);
    assert!(store.collect().unwrap().is_empty());
    store
        .replace_profile_roots("one", &roots, &BTreeMap::new())
        .unwrap();
    assert_eq!(store.collect().unwrap().len(), 2);
}

#[test]
fn candidate_process_loss_releases_only_temporary_roots() {
    // The child publishes its lease on a separate pipe from libtest's progress
    // output, then keeps the lease until the parent closes its input.
    use std::io::BufRead;
    const CHILD: &str = "RSI_STAGING_PROCESS_TEST";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = std::path::PathBuf::from(root);
        let store = PackageStore::open(&root.join("store")).unwrap();
        let candidate = store
            .stage_for_process(
                "one",
                &[source(&root, "candidate", b"new")],
                &[],
                "portable",
                || Ok(()),
            )
            .unwrap();
        eprintln!("{}", candidate.packages["candidate"]);
        std::io::stdin().read_line(&mut String::new()).unwrap();
        // Simulate abrupt loss: no Rust destructors release the process lease.
        std::process::exit(71);
    }
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("store")).unwrap();
    let active = store
        .install(
            &[source(root.path(), "active", b"old")],
            &[],
            &[],
            "portable",
        )
        .unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "candidate_process_loss_releases_only_temporary_roots",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, root.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let digest = std::io::BufReader::new(child.stderr.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let retained = store.collect().unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(71));
    assert!(retained.is_empty());
    assert_eq!(store.collect().unwrap(), [digest]);
    assert!(store.profile_roots("one").unwrap().is_empty());
    assert_eq!(store.resolution().unwrap().packages, active.packages);
}

#[test]
fn producer_fence_rejects_after_staging_without_changing_selection() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let initial = store
        .install(
            &[source(root.path(), "web", b"first")],
            &[],
            &[],
            "windows-x86_64",
        )
        .unwrap();
    let result = store.install_checked(
        &[source(root.path(), "web", b"second")],
        &[],
        &[],
        "windows-x86_64",
        || Err(Error::Invalid("source changed".into())),
    );
    assert!(result.is_err());
    assert_eq!(
        serde_json::to_value(store.resolution().unwrap()).unwrap(),
        serde_json::to_value(initial).unwrap()
    );
    assert!(store.collect().unwrap().is_empty());
}

#[test]
fn installation_recovers_an_abandoned_stage_without_a_manifest() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    let stage = path
        .join("objects")
        .join(format!("stage-{}", "a".repeat(32)));
    rsi_files_native_fs::create_absolute_directory_no_follow(&stage).unwrap();
    store
        .install(
            &[source(root.path(), "web", b"ready")],
            &[],
            &[],
            "windows-x86_64",
        )
        .unwrap();
    assert!(!stage.exists());
    assert_eq!(store.acquire("web").unwrap().manifest().name, "web");
}

#[test]
fn debug_executable_lengths_are_admitted_with_a_finite_disk_bound() {
    let root = temporary_root();
    let source = source(root.path(), "core", b"length declaration");
    let mut manifest: Manifest = serde_json::from_slice(&source.manifest).unwrap();
    manifest.files[0].bytes = 1_601_116_312; // Measured ordinary Linux debug CLI.
    Manifest::parse(&serde_json::to_vec(&manifest).unwrap()).unwrap();
    manifest.files[0].bytes = MAX_FILE_BYTES + 1;
    assert!(Manifest::parse(&serde_json::to_vec(&manifest).unwrap()).is_err());
}

#[test]
fn incompatible_selection_never_creates_a_generation_lease() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    let mut input = source(root.path(), "web", b"first");
    let mut manifest: Manifest = serde_json::from_slice(&input.manifest).unwrap();
    let mut interfaces = [Interface {
        name: "session".into(),
        version: 81,
    }];
    manifest.requires = interfaces.to_vec();
    input.manifest = serde_json::to_vec(&manifest).unwrap();
    let resolution = store
        .install(&[input], &[], &interfaces, "portable")
        .unwrap();
    let digest = &resolution.packages["web"].digest;
    let lease = path.join("leases").join(digest);
    assert!(!lease.try_exists().unwrap());
    interfaces[0].version += 1;
    assert!(matches!(
        store.acquire_compatible("web", &interfaces),
        Err(Error::MissingInterface { version: 81, .. })
    ));
    assert!(!lease.try_exists().unwrap());
    interfaces[0].version -= 1;
    let admitted = store.acquire_compatible("web", &interfaces).unwrap();
    assert_eq!(admitted.digest(), digest);
    assert!(lease.try_exists().unwrap());
}

#[test]
fn update_keeps_leased_bytes_and_failed_install_keeps_resolution() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let first = source(root.path(), "web", b"first");
    let initial = store.install(&[first], &[], &[], "windows-x86_64").unwrap();
    let lease = store.acquire("web").unwrap();
    let first_path = lease
        .export("main", ExportKind::ApplicationProfile)
        .unwrap();
    let second = source(root.path(), "web", b"second");
    store
        .install(&[second], &[], &[], "windows-x86_64")
        .unwrap();
    assert_eq!(std::fs::read(first_path).unwrap(), b"first");
    let current = store.acquire("web").unwrap();
    assert_eq!(
        std::fs::read(
            current
                .export("main", ExportKind::ApplicationProfile)
                .unwrap()
        )
        .unwrap(),
        b"second"
    );
    let before = store.resolution().unwrap();
    assert_ne!(initial.packages, before.packages);
    let exact = store
        .acquire_exact("web", &initial.packages["web"].digest)
        .unwrap();
    assert_eq!(exact.digest(), lease.digest());
    assert!(store.collect().unwrap().is_empty());
    drop(exact);
    drop(lease);
    assert_eq!(
        store.collect().unwrap(),
        vec![initial.packages["web"].digest.clone()]
    );
    let broken = source(root.path(), "web", b"third");
    std::fs::write(broken.directory.join("application.toml"), b"bad").unwrap();
    assert!(
        store
            .install(&[broken], &[], &[], "windows-x86_64")
            .is_err()
    );
    assert_eq!(before.packages, store.resolution().unwrap().packages);
    assert!(
        store.collect().unwrap().is_empty(),
        "failed stage was reclaimed before returning"
    );
    store.uninstall(&["web".into()]).unwrap();
    assert!(
        store.collect().unwrap().is_empty(),
        "live current lease survives uninstall"
    );
    drop(current);
    assert_eq!(
        store.collect().unwrap(),
        vec![before.packages["web"].digest.clone()]
    );
}

#[test]
fn reviewed_removal_compares_the_selected_generation_and_preserves_live_holders() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let first = store
        .install(&[source(root.path(), "tool", b"v1")], &[], &[], "portable")
        .unwrap();
    let next = store
        .install(&[source(root.path(), "tool", b"v2!")], &[], &[], "portable")
        .unwrap();
    assert!(matches!(
        store.uninstall_exact("tool", &first.packages["tool"].digest),
        Err(rsi_packages::Error::SelectionChanged)
    ));
    let digest = &next.packages["tool"].digest;
    let lease = store.acquire("tool").unwrap();
    assert!(matches!(
        store.uninstall_exact("tool", digest),
        Err(rsi_packages::Error::InUse)
    ));
    assert_eq!(store.resolution().unwrap().packages, next.packages);
    drop(lease);
    assert!(
        store
            .uninstall_exact("tool", digest)
            .unwrap()
            .packages
            .is_empty()
    );
}

#[test]
fn installing_a_consumer_reuses_the_exact_current_dependency_and_rejects_duplicates() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let original = store
        .install(
            &[source(root.path(), "worker", b"input")],
            &[],
            &[],
            "portable",
        )
        .unwrap();
    let mut consumer = source(root.path(), "app", b"body");
    let mut manifest = Manifest::parse(&consumer.manifest).unwrap();
    manifest.dependencies.push(Dependency {
        name: "worker".into(),
        digest: original.packages["worker"].digest.clone(),
    });
    consumer.manifest = serde_json::to_vec(&manifest).unwrap();
    let next = store.install(&[consumer], &[], &[], "portable").unwrap();
    assert_eq!(next.packages.len(), 2);
    assert_eq!(next.packages["worker"], original.packages["worker"]);
    let duplicates = [
        source(root.path(), "app", b"new"),
        source(root.path(), "app", b"other"),
    ];
    assert!(store.install(&duplicates, &[], &[], "portable").is_err());
    assert!(
        store
            .stage_for_process("local", &duplicates, &[], "portable", || Ok(()))
            .is_err()
    );
    assert_eq!(next.packages, store.resolution().unwrap().packages);
    assert!(store.collect().unwrap().is_empty());
}

#[test]
fn exact_dependencies_publish_together_and_cannot_be_partially_updated() {
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let dependency = source(root.path(), "worker", b"worker");
    let digest = hex::encode(Sha256::digest(&dependency.manifest));
    let mut application = source(root.path(), "web", b"web");
    let mut manifest = Manifest::parse(&application.manifest).unwrap();
    manifest.dependencies.push(Dependency {
        name: "worker".into(),
        digest,
    });
    application.manifest = serde_json::to_vec(&manifest).unwrap();
    assert!(
        store
            .install(
                &[InstallSource {
                    directory: application.directory.clone(),
                    manifest: application.manifest.clone(),
                    provenance: Provenance::Local
                }],
                &[],
                &[],
                "linux-x86_64"
            )
            .is_err()
    );
    store
        .install(&[application, dependency], &[], &[], "linux-x86_64")
        .unwrap();
    let old = store.resolution().unwrap();
    assert!(matches!(
        store.uninstall_exact("worker", &old.packages["worker"].digest),
        Err(rsi_packages::Error::Required { consumer, dependency })
            if consumer == "web" && dependency == "worker"
    ));
    assert!(matches!(
        store.uninstall(&["worker".into()]),
        Err(rsi_packages::Error::Required { .. })
    ));
    assert_eq!(old.packages, store.resolution().unwrap().packages);
    let update = source(root.path(), "worker", b"new worker");
    assert!(store.install(&[update], &[], &[], "linux-x86_64").is_err());
    assert_eq!(old.packages, store.resolution().unwrap().packages);
    store.acquire("web").unwrap();
    let mut corrupt = old.clone();
    corrupt.packages.remove("worker");
    std::fs::write(
        root.path().join("packages/resolution.json"),
        serde_json::to_vec(&corrupt).unwrap(),
    )
    .unwrap();
    assert!(
        store.collect().is_err(),
        "durable dependency corruption must stop GC before removal"
    );
    store
        .acquire_exact("worker", &old.packages["worker"].digest)
        .unwrap();
}

#[test]
fn manifest_rejects_escaping_case_aliases_devices_and_missing_interfaces() {
    let root = temporary_root();
    let source = source(root.path(), "web", b"test");
    let mut base = Manifest::parse(&source.manifest).unwrap();
    base.exports.clear();
    for name in [
        "../outside",
        "/absolute",
        "C:/file",
        "a\\b",
        "NUL.txt",
        "nested/Com1 .txt",
        "nested/conOUT$ .log",
        "a/../b",
        "a.",
        "a//b",
    ] {
        let mut manifest = base.clone();
        manifest.files[0].path = name.into();
        assert!(manifest.validate().is_err(), "{name}");
    }
    let mut deep = base.clone();
    deep.files[0].path = "a/".repeat(127) + "file";
    deep.validate().unwrap();
    deep.files[0].path.push_str("/deeper");
    assert!(deep.validate().is_err());
    let mut duplicate = base.clone();
    let mut alias = duplicate.files[0].clone();
    alias.path = alias.path.to_ascii_uppercase();
    duplicate.files.push(alias);
    assert!(duplicate.validate().is_err());
    let interface = Interface {
        name: "session".into(),
        version: 1,
    };
    let mut required = base;
    required.requires.push(interface.clone());
    assert!(required.admit_interfaces(&[]).is_err());
    required.admit_interfaces(&[interface]).unwrap();
}

#[test]
fn purge_admits_supported_interrupted_stages_and_preflights_before_deletion() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    for index in 0..257 {
        rsi_files_native_fs::create_absolute_directory_no_follow(
            &path.join("objects").join(format!("stage-{index:032x}")),
        )
        .unwrap();
    }
    store.into_purge().unwrap().purge().unwrap();
    let remaining: Vec<_> = std::fs::read_dir(path.join("objects"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    #[cfg(windows)]
    assert_eq!(remaining, [std::ffi::OsString::from(".rsi-namespace-pin")]);
    #[cfg(not(windows))]
    assert!(remaining.is_empty());

    let store = PackageStore::open(&path).unwrap();
    let stage = path.join("objects").join(format!("stage-{:032x}", 0));
    rsi_files_native_fs::create_absolute_directory_no_follow(&stage).unwrap();
    std::fs::write(stage.join("payload"), b"preserved").unwrap();
    rsi_files_native_fs::create_absolute_directory_no_follow(&path.join("objects/unknown"))
        .unwrap();
    assert!(store.into_purge().is_err());
    assert_eq!(std::fs::read(stage.join("payload")).unwrap(), b"preserved");
}

#[test]
fn interrupted_stages_do_not_exhaust_recovery_enumeration() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    for index in 0..257 {
        rsi_files_native_fs::create_absolute_directory_no_follow(
            &path.join("objects").join(format!("stage-{index:032x}")),
        )
        .unwrap();
    }
    store
        .install(
            &[source(root.path(), "web", b"ready")],
            &[],
            &[],
            "windows-x86_64",
        )
        .unwrap();
    assert_eq!(store.acquire("web").unwrap().manifest().name, "web");
}

#[test]
fn read_only_acquisition_shares_the_coordinator_and_pins_before_gc() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    store
        .install(
            &[source(root.path(), "web", b"ready")],
            &[],
            &[],
            "windows-x86_64",
        )
        .unwrap();
    let reader = std::fs::File::open(path.join("writer.lock")).unwrap();
    reader.lock_shared().unwrap();
    assert_eq!(store.resolution().unwrap().packages.len(), 1);
    let package = store.acquire("web").unwrap();
    assert!(matches!(store.collect(), Err(Error::Busy)));
    drop(reader);
    store.uninstall(&["web".into()]).unwrap();
    assert!(store.collect().unwrap().is_empty());
    drop(package);
    assert_eq!(store.collect().unwrap().len(), 1);
}

#[test]
fn signed_admission_requires_verified_manifest_and_retains_failed_download_high_water() {
    use ring::signature::KeyPair as _;
    let root = temporary_root();
    let store = PackageStore::open(&root.path().join("packages")).unwrap();
    let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
    let public = key.public_key().as_ref().try_into().unwrap();
    let mut input = source(root.path(), "web", b"first");
    let digest = hex::encode(Sha256::digest(&input.manifest));
    let sign = |sequence| {
        let bytes = serde_json::to_vec(&Repository {
            format: 1,
            name: "fixture".into(),
            sequence,
            issued: 100,
            expires: 200,
            packages: BTreeMap::from([(
                "web".into(),
                BTreeMap::from([(
                    "portable".into(),
                    RepositoryTarget {
                        digest: digest.clone(),
                        manifest: "web/package.json".into(),
                    },
                )]),
            )]),
        })
        .unwrap();
        SignedRepository {
            payload: hex::encode(&bytes),
            signature: hex::encode(key.sign(&bytes).as_ref()),
        }
    };
    let (verified, accepted) = store
        .accept_repository(&sign(2), &public, "fixture", 150)
        .unwrap();
    assert!(accepted.packages.is_empty());
    assert_eq!(accepted.trust["fixture"].sequence, 2);
    let resolution = root.path().join("packages/resolution.json");
    let checkpoint = mark_resolution(&resolution);
    input.provenance = Provenance::Signed {
        repository: "fixture".into(),
        sequence: 2,
        payload: verified.receipt().digest.clone(),
    };
    // A durable receipt alone must not grant authority to install content.
    assert!(store.install(&[input], &[], &[], "windows-x86_64").is_err());
    assert!(store.resolution().unwrap().packages.is_empty());
    assert_eq!(store.resolution().unwrap().trust["fixture"].sequence, 2);
    assert!(
        store
            .accept_repository(&sign(1), &public, "fixture", 150)
            .is_err()
    );
    let (verified, _) = store
        .accept_repository(&sign(2), &public, "fixture", 150)
        .unwrap();
    let mut other = source(root.path(), "web", b"unauthorized");
    assert_eq!(
        std::fs::metadata(&resolution).unwrap().modified().unwrap(),
        checkpoint
    );
    other.provenance = Provenance::Signed {
        repository: "fixture".into(),
        sequence: 2,
        payload: verified.receipt().digest.clone(),
    };
    assert!(
        store
            .install(&[other], &[verified], &[], "windows-x86_64")
            .is_err()
    );
    let (verified, _) = store
        .accept_repository(&sign(2), &public, "fixture", 150)
        .unwrap();
    let mut input = source(root.path(), "web", b"first");
    assert_eq!(
        std::fs::metadata(&resolution).unwrap().modified().unwrap(),
        checkpoint
    );
    store
        .install(std::slice::from_ref(&input), &[], &[], "windows-x86_64")
        .unwrap();
    input.provenance = Provenance::Signed {
        repository: "fixture".into(),
        sequence: 2,
        payload: verified.receipt().digest.clone(),
    };
    store
        .install(&[input], &[verified], &[], "windows-x86_64")
        .unwrap();
    assert!(matches!(
        store.resolution().unwrap().packages["web"].provenance,
        Provenance::Signed { sequence: 2, .. }
    ));
    assert_eq!(store.acquire("web").unwrap().manifest().name, "web");
    store.uninstall(&["web".into()]).unwrap();
    drop(store);
    let reopened = PackageStore::open(&root.path().join("packages")).unwrap();
    assert_eq!(reopened.resolution().unwrap().trust["fixture"].sequence, 2);
}

#[cfg(unix)]
#[test]
fn retained_store_parent_does_not_follow_a_replaced_root() {
    let root = temporary_root();
    let selected = root.path().join("packages");
    let store = PackageStore::open(&selected).unwrap();
    store
        .install(
            &[source(root.path(), "web", b"original")],
            &[],
            &[],
            "linux-x86_64",
        )
        .unwrap();
    let lease = store.acquire("web").unwrap();
    let exported = lease
        .export("main", ExportKind::ApplicationProfile)
        .unwrap();
    assert_eq!(std::fs::read(&exported).unwrap(), b"original");
    std::fs::rename(&selected, root.path().join("retained")).unwrap();
    std::fs::create_dir(&selected).unwrap();
    std::fs::create_dir_all(exported.parent().unwrap()).unwrap();
    std::fs::write(&exported, b"replacement").unwrap();
    assert!(
        lease
            .export("main", ExportKind::ApplicationProfile)
            .is_err()
    );
    assert_eq!(store.acquire("web").unwrap().manifest().files[0].bytes, 8);
    assert!(
        store
            .acquire("web")
            .unwrap()
            .export("main", ExportKind::ApplicationProfile)
            .is_err()
    );
}

#[test]
fn publisher_and_consumer_share_manifest_acceptance_cases() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("../manifest-conformance.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let bytes = serde_json::to_vec(&case["manifest"]).unwrap();
        assert_eq!(
            Manifest::parse(&bytes).is_ok(),
            case["valid"].as_bool().unwrap(),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn unknown_object_is_retained_with_actionable_recovery() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    std::fs::create_dir(path.join("objects/operator-backup")).unwrap();
    let failure = store.collect().unwrap_err().to_string();
    assert!(failure.contains("operator-backup") && failure.contains("move it outside"));
    std::fs::rename(
        path.join("objects/operator-backup"),
        root.path().join("retained-backup"),
    )
    .unwrap();
    assert!(store.collect().unwrap().is_empty());
}

#[test]
fn manifest_integer_tokens_and_duplicate_fields_are_not_silently_coerced() {
    let root = temporary_root();
    let input = source(root.path(), "web", b"test");
    let bytes = String::from_utf8(input.manifest).unwrap();
    assert!(Manifest::parse(bytes.replace("\"format\":2", "\"format\":2.0").as_bytes()).is_err());
    assert!(
        Manifest::parse(
            bytes
                .replace("\"format\":2", "\"format\":2,\"format\":2")
                .as_bytes()
        )
        .is_err()
    );
}

#[test]
fn absent_generations_do_not_accumulate_leases_or_poison_purge() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    for index in 0..257 {
        assert!(
            store
                .acquire_exact("missing", &format!("{index:064x}"))
                .is_err()
        );
    }
    assert_eq!(
        std::fs::read_dir(path.join("leases"))
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name().to_string_lossy().len() == 64)
            .count(),
        0
    );
    assert!(store.collect().unwrap().is_empty());
    store.into_purge().unwrap().purge().unwrap();
}

#[test]
fn orphan_lease_repair_is_bounded_and_preserves_busy_generations() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    let leases =
        rsi_files_native_fs::open_absolute_directory_no_follow(&path.join("leases")).unwrap();
    for index in 0..1000 {
        rsi_files_native_fs::create_relative_private_file_no_follow(
            &leases,
            std::path::Path::new(&format!("{index:064x}")),
        )
        .unwrap();
    }
    for _ in 0..2 {
        let result = store.collect();
        assert!(
            matches!(result, Err(Error::MaintenanceIncomplete { removed: 384 })),
            "{result:?}"
        );
    }
    assert!(store.collect().unwrap().is_empty());
    let busy_path = path.join("leases").join(format!("{:064x}", 1001));
    let file = rsi_files_native_fs::create_relative_private_file_no_follow(
        &leases,
        busy_path.file_name().unwrap().as_ref(),
    )
    .unwrap();
    file.lock_shared().unwrap();
    assert!(store.collect().unwrap().is_empty());
    assert!(busy_path.exists());
    assert!(matches!(
        PackageStore::open(&path).unwrap().into_purge(),
        Err(Error::Busy)
    ));
    drop(file);
    store.into_purge().unwrap().purge().unwrap();
    assert!(!busy_path.exists());
}

#[test]
fn offline_purge_excludes_users_and_writers_and_preserves_unknown_root_files() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    let installed = store
        .install(
            &[source(root.path(), "web", b"payload")],
            &[],
            &[],
            "windows-x86_64",
        )
        .unwrap();
    let lease = store.acquire("web").unwrap();
    assert!(PackageStore::open(&path).unwrap().into_purge().is_err());
    assert!(
        path.join("objects")
            .join(&installed.packages["web"].digest)
            .exists()
    );
    drop(lease);
    std::fs::write(path.join("user-file"), "keep").unwrap();
    let purge = PackageStore::open(&path).unwrap().into_purge().unwrap();
    assert!(
        store
            .install(
                &[source(root.path(), "other", b"new")],
                &[],
                &[],
                "windows-x86_64"
            )
            .is_err()
    );
    purge.purge().unwrap();
    assert!(
        !path
            .join("objects")
            .join(&installed.packages["web"].digest)
            .exists()
    );
    assert!(!path.join("resolution.json").exists());
    assert!(
        path.join("leases")
            .join(&installed.packages["web"].digest)
            .exists()
    );
    assert_eq!(std::fs::read(path.join("user-file")).unwrap(), b"keep");
}

#[test]
fn offline_purge_removes_multiple_large_abandoned_stages_in_one_pass() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();
    // Each interrupted stage is within the per-object file limit; together they
    // exceed the former unrelated 16384-entry cap on the whole store.
    for object in 0..5 {
        let stage = path.join("objects").join(format!("stage-{object:032x}"));
        std::fs::create_dir(&stage).unwrap();
        for file in 0..3400 {
            std::fs::write(stage.join(format!("{file}")), []).unwrap();
        }
    }
    store.into_purge().unwrap().purge().unwrap();
    let remaining: Vec<_> = std::fs::read_dir(path.join("objects"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    #[cfg(windows)]
    assert_eq!(remaining, [std::ffi::OsString::from(".rsi-namespace-pin")]);
    #[cfg(not(windows))]
    assert!(remaining.is_empty());
}

#[test]
fn resolution_document_exceeding_one_mib_round_trips_cleanly_within_symmetric_lock_bound() {
    let root = temporary_root();
    let path = root.path().join("packages");
    let store = PackageStore::open(&path).unwrap();

    // Install one real object, then synthesize a valid 4,096-entry signed Resolution (> 1.4 MiB)
    // and verify `resolution()` reads it cleanly without bricking the store (R8).
    let installed = store
        .install(&[source(root.path(), "seed", b"ok")], &[], &[], "portable")
        .unwrap();
    let seed_digest = installed.packages["seed"].digest.clone();
    let repo_name = "r".repeat(64);
    let receipt_digest = "a".repeat(64);
    let mut big_res = rsi_packages::Resolution::default();
    big_res.trust.insert(
        repo_name.clone(),
        rsi_packages::TrustReceipt {
            repository: repo_name.clone(),
            sequence: 1,
            digest: receipt_digest.clone(),
        },
    );
    for idx in 0..4096 {
        let pkg_name = format!("pkg-{idx:04}-{}", "x".repeat(48));
        big_res.packages.insert(
            pkg_name,
            rsi_packages::Selection {
                digest: seed_digest.clone(),
                provenance: rsi_packages::Provenance::Signed {
                    repository: repo_name.clone(),
                    sequence: 1,
                    payload: receipt_digest.clone(),
                },
            },
        );
    }
    let raw_bytes = serde_json::to_vec(&big_res).unwrap();
    assert!(
        raw_bytes.len() > 1024 * 1024,
        "4,096 signed max-identifier selections must exceed 1 MiB (actual: {} bytes)",
        raw_bytes.len()
    );
    std::fs::write(path.join("resolution.json"), &raw_bytes).unwrap();
    let loaded = store.resolution().unwrap();
    assert_eq!(loaded.packages.len(), 4096);

    // Oversized (> 8 MiB) corrupt resolution.json is still bounded and rejected before parsing!
    let mut padded = raw_bytes;
    padded.resize(8 * 1024 * 1024 + 64, b' ');
    std::fs::write(path.join("resolution.json"), &padded).unwrap();
    assert!(store.resolution().is_err());
}
