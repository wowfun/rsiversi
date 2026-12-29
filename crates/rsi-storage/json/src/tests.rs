use super::*;
use serde_json::json;

fn config(path: PathBuf) -> JsonStorageConfig {
    JsonStorageConfig {
        name: "test".into(),
        path,
        maximum_document_bytes: 1024 * 1024,
        consolidate_single_units: false,
    }
}
#[cfg(any(unix, windows))]
fn spec(layout: Layout, version: u32) -> UnitDescriptor {
    UnitDescriptor::new(
        "unit".into(),
        version,
        std::collections::BTreeSet::new(),
        BTreeMap::from([("rows".into(), RecordPolicy::Reject)]),
        true,
        layout,
    )
    .unwrap()
}
#[cfg(any(unix, windows))]
fn change(key: &str, value: Option<serde_json::Value>) -> Mutation {
    Mutation {
        address: Address::record("rows", key).unwrap(),
        value: value.map(|v| EncodedValue::encode(&v).unwrap()),
    }
}
#[test]
fn configuration_is_validated_before_native_admission() {
    for path in [PathBuf::from("relative"), PathBuf::new()] {
        assert!(matches!(
            config(path).validate(),
            Err(StorageError::InvalidInput(_))
        ));
    }
    let root = tempfile::tempdir().unwrap();
    let mut options = config(root.path().join("missing"));
    options.maximum_document_bytes = MAXIMUM_DOCUMENT_BYTES;
    #[cfg(any(unix, windows))]
    options.validate().unwrap();
    options.maximum_document_bytes += 1;
    assert!(matches!(
        options.validate(),
        Err(StorageError::InvalidInput(_))
    ));
    assert!(!options.path.exists());
}
#[test]
fn document_size_is_checked_at_the_buffered_file_boundary() {
    #[derive(Default)]
    struct Output {
        bytes: Vec<u8>,
        writes: usize,
    }
    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            self.bytes.write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    for text in ["short".to_owned(), "long".repeat(8192)] {
        let document = json!({"task": text, "end": true});
        let expected = serde_json::to_vec(&document).unwrap();
        let mut exact = BoundedWriter::new(Output::default(), expected.len());
        io::encode_document(&document, &mut exact).unwrap();
        let output = exact.into_inner();
        assert_eq!(output.bytes, expected);
        if text == "short" {
            assert_eq!(output.writes, 1);
        }
        let mut short = BoundedWriter::new(Vec::new(), expected.len() - 1);
        assert!(matches!(
            io::encode_document(&document, &mut short),
            Err(StorageError::InvalidInput(_))
        ));
        let prefix = short.into_inner();
        assert!(prefix.len() < expected.len() && expected.starts_with(&prefix));
    }
}
#[test]
fn byte_limit_and_underlying_invalid_input_are_distinct() {
    struct Reject;
    impl Write for Reject {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(std::io::ErrorKind::InvalidInput))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    assert!(matches!(
        io::encode_document(&json!("long"), &mut BoundedWriter::new(Vec::new(), 1)),
        Err(StorageError::InvalidInput(_))
    ));
    assert!(matches!(
        io::encode_document(&json!("long"), &mut BoundedWriter::new(Reject, 1024)),
        Err(StorageError::Io(_))
    ));
}

#[cfg(any(unix, windows))]
mod native {
    use super::*;

    #[tokio::test]
    async fn identical_batches_do_not_replace_single_documents_but_a_new_version_does() {
        for combined in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let mut options = config(directory.path().join("store"));
            options.consolidate_single_units = combined;
            let backend = JsonBackend::open(options.clone()).unwrap();
            let descriptor = |version| {
                UnitDescriptor::new(
                    "unit".into(),
                    version,
                    if version == 1 {
                        std::collections::BTreeSet::new()
                    } else {
                        [1].into()
                    },
                    spec(Layout::Single, 1).tables().clone(),
                    true,
                    Layout::Single,
                )
                .unwrap()
            };
            let put = |bytes: &[u8]| Mutation {
                address: Address::record("rows", "entry").unwrap(),
                value: Some(EncodedValue::from_bytes(bytes.to_vec()).unwrap()),
            };
            let bytes = br#"{ "n": 1 }"#;
            let first = backend.open(descriptor(1)).await.unwrap();
            assert_eq!(first.snapshot.version, None);
            first.unit.write(vec![put(bytes)]).await.unwrap();
            assert!(first.snapshot.records.is_empty());
            drop(first);
            let path = options.path.join(if combined {
                consolidated::STORE_FILE_NAME.to_owned()
            } else {
                format!("{}.json", hash(b"unit"))
            });
            let before = fs::read(&path).unwrap();
            let changes = vec![change("missing", None), put(bytes)];
            let reject = || StorageError::Io("redundant publication".into());
            let result = owned(&backend, descriptor(1))
                .await
                .publish(changes, move |_, _, _| Err(reject()))
                .await;
            assert_eq!(result, Ok(()), "combined={combined}");
            let rejected = owned(&backend, descriptor(2))
                .await
                .publish(vec![put(bytes)], |_, _, _| {
                    Err(StorageError::Io("version write failed".into()))
                })
                .await;
            assert!(matches!(rejected, Err(StorageError::Io(_))));
            let upgraded = backend.open(descriptor(2)).await.unwrap();
            assert_eq!(upgraded.snapshot.version, Some(1));
            upgraded
                .unit
                .write(vec![change("missing", None)])
                .await
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
            upgraded.unit.write(vec![put(bytes)]).await.unwrap();
            drop(upgraded);
            let current = backend.open(descriptor(2)).await.unwrap();
            assert_eq!(current.snapshot.version, Some(2));
            let key = Address::record("rows", "entry").unwrap();
            let original = &current.snapshot.records[&key];
            assert_eq!(original.as_bytes(), bytes);
            current.unit.write(vec![put(br#"{"n":1}"#)]).await.unwrap();
            assert_eq!(original.as_bytes(), bytes);
            drop(current);
            drop(backend);
            let reopened = JsonBackend::open(options).unwrap();
            let current = reopened.open(descriptor(2)).await.unwrap();
            assert_eq!(
                current.snapshot.records[&Address::record("rows", "entry").unwrap()].as_bytes(),
                br#"{"n":1}"#
            );
            current
                .unit
                .write(vec![Mutation {
                    address: Address::record("rows", "entry").unwrap(),
                    value: None,
                }])
                .await
                .unwrap();
            drop(current);
            let empty = reopened.open(descriptor(2)).await.unwrap();
            assert_eq!(empty.snapshot.version, Some(2));
            assert!(empty.snapshot.records.is_empty());
        }
    }

    #[tokio::test]
    async fn per_record_first_publication_holds_the_consolidated_writer_lease() {
        let directory = tempfile::tempdir().unwrap();
        let mut options = config(directory.path().join("lazy-root"));
        options.consolidate_single_units = true;
        let backend = JsonBackend::open(options.clone()).unwrap();
        let unit = backend.open(spec(Layout::PerRecord, 1)).await.unwrap();
        unit.unit
            .write(vec![change("missing", None)])
            .await
            .unwrap();
        assert!(!options.path.exists());
        unit.unit
            .write(vec![change("first", Some(json!(1)))])
            .await
            .unwrap();
        assert!(matches!(
            JsonBackend::open(options.clone()),
            Err(StorageError::Io(_))
        ));
        drop((unit, backend));
        let reader = JsonBackend::open(options).unwrap();
        let loaded = reader.open(spec(Layout::PerRecord, 1)).await.unwrap();
        assert_eq!(loaded.snapshot.records.len(), 1);
    }

    #[tokio::test]
    async fn lazy_root_does_not_overwrite_another_generation_after_its_lease_ends() {
        for layout in [Layout::Single, Layout::PerRecord] {
            let directory = tempfile::tempdir().unwrap();
            let mut options = config(directory.path().join("shared"));
            options.consolidate_single_units = true;
            let stale = JsonBackend::open(options.clone()).unwrap();
            let empty = stale.open(spec(layout, 1)).await.unwrap();
            assert!(!options.path.exists());
            let writer = JsonBackend::open(options.clone()).unwrap();
            let active = writer.open(spec(layout, 1)).await.unwrap();
            active
                .unit
                .write(vec![change("shared", Some(json!(1)))])
                .await
                .unwrap();
            drop((active, writer));
            assert_eq!(
                empty
                    .unit
                    .write(vec![change("shared", Some(json!(2)))])
                    .await,
                Err(StorageError::RecoveryRequired),
                "{layout:?}"
            );
            assert_eq!(
                stale.ensure_available(),
                Err(StorageError::RecoveryRequired)
            );
            let fresh = JsonBackend::open(options).unwrap();
            let loaded = fresh.open(spec(layout, 1)).await.unwrap();
            let key = Address::record("rows", "shared").unwrap();
            assert_eq!(loaded.snapshot.records[&key].as_bytes(), b"1");
        }
    }

    fn named_single(name: &str) -> UnitDescriptor {
        UnitDescriptor::new(
            name.into(),
            1,
            std::collections::BTreeSet::new(),
            BTreeMap::from([("rows".into(), RecordPolicy::Reject)]),
            true,
            Layout::Single,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn single_units_reopen_together_across_backend_generations() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path().join("single-recovery-root"));
        {
            let writer = JsonBackend::open(config.clone()).unwrap();
            for name in ["first", "second"] {
                let opened = writer.open(named_single(name)).await.unwrap();
                opened
                    .unit
                    .write(vec![change("k", Some(json!(name)))])
                    .await
                    .unwrap();
            }
        }
        for _ in 0..2 {
            let reader = JsonBackend::open(config.clone()).unwrap();
            for name in ["first", "second", "first", "second"] {
                let opened = reader.open(named_single(name)).await.unwrap();
                assert_eq!(
                    opened.snapshot.records[&Address::record("rows", "k").unwrap()]
                        .decode::<String>()
                        .unwrap(),
                    name
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_dangling_document_symlink_is_corruption() {
        for combined in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("storage");
            fs::create_dir(&path).unwrap();
            let mut options = config(path.clone());
            options.consolidate_single_units = combined;
            let document = if combined {
                path.join(consolidated::STORE_FILE_NAME)
            } else {
                path.join(format!("{}.json", hash(b"unit")))
            };
            std::os::unix::fs::symlink("missing", document).unwrap();
            let backend = JsonBackend::open(options).unwrap();
            assert!(matches!(
                backend.open(spec(Layout::Single, 1)).await,
                Err(StorageError::Corrupt(_))
            ));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_rejects_documents_writable_by_other_users_without_changing_them() {
        use std::os::unix::fs::PermissionsExt as _;
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("storage");
        let backend = JsonBackend::open(config(root.clone())).unwrap();
        let unit = backend.open(spec(Layout::Single, 1)).await.unwrap();
        unit.unit
            .write(vec![change("owned", Some(json!(true)))])
            .await
            .unwrap();
        drop(unit);
        let path = root.join(format!("{}.json", hash(b"unit")));
        let bytes = fs::read(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
        assert!(matches!(
            backend.open(spec(Layout::Single, 1)).await,
            Err(StorageError::Io(_))
        ));
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_pins_active_storage_and_refuses_a_nonprivate_document() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("storage");
        let backend = JsonBackend::open(config(root.clone())).unwrap();
        let unit = backend.open(spec(Layout::Single, 1)).await.unwrap();
        assert!(!root.exists());
        unit.unit
            .write(vec![change("owned", Some(json!(true)))])
            .await
            .unwrap();
        let moved = temporary.path().join("moved");
        assert!(fs::rename(&root, &moved).is_err());
        drop(unit);
        drop(backend);
        fs::rename(&root, &moved).unwrap();
        let path = moved.join(format!("{}.json", hash(b"unit")));
        let bytes = fs::read(&path).unwrap();
        let acl = std::process::Command::new("icacls.exe")
            .arg(&path)
            .args(["/grant", "*S-1-5-11:(R)"])
            .output()
            .unwrap();
        assert!(
            acl.status.success(),
            "could not set fixture read permission"
        );
        let backend = JsonBackend::open(config(moved)).unwrap();
        assert!(backend.open(spec(Layout::Single, 1)).await.is_err());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[tokio::test]
    async fn full_domain_allowance_covers_escaped_keys_and_record_envelopes() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("storage");
        let backend = JsonBackend::open(config(root.clone())).unwrap();
        let unit_name = "u".repeat(rsi_storage::MAXIMUM_STORAGE_IDENTIFIER_BYTES);
        let descriptor = UnitDescriptor::new(
            unit_name.clone(),
            u32::MAX,
            std::collections::BTreeSet::new(),
            spec(Layout::Single, 1).tables().clone(),
            false,
            Layout::Single,
        )
        .unwrap();
        let opened = backend.open(descriptor).await.unwrap();
        let key = "\0".repeat(rsi_storage::MAXIMUM_STORAGE_IDENTIFIER_BYTES);
        let entry = change(&key, Some(json!(0)));
        let logical = entry
            .address
            .raw_entry_bytes(entry.value.as_ref().unwrap().encoded_len())
            .unwrap();
        let path = root.join(format!("{}.json", hash(unit_name.as_bytes())));
        opened.unit.write(vec![entry]).await.unwrap();
        let one = fs::read(&path).unwrap().len();
        opened.unit.write(vec![change(&key, None)]).await.unwrap();
        let empty = fs::read(path).unwrap().len();
        let overhead = one - empty - logical + 1; // Comma between adjacent records.
        assert!(
            empty + MAXIMUM_STORAGE_DOMAIN_BYTES + MAXIMUM_STORAGE_RECORDS * overhead
                <= MAXIMUM_DOCUMENT_BYTES
        );
    }

    fn assert_single_accounting(unit: &JsonUnit) {
        let UnitState::Single(file) = &unit.state else {
            unreachable!()
        };
        let file = file.lock().unwrap();
        let single::Contents { records, size, .. } = &file.data;
        let expected_bytes: usize = records
            .iter()
            .map(|(address, value)| address.raw_entry_bytes(value.encoded_len()).unwrap())
            .sum();
        assert_eq!(size.records(), records.len());
        assert_eq!(size.bytes(), expected_bytes);
    }

    #[tokio::test]
    async fn single_batch_rollback_preserves_values_and_incremental_accounting() {
        let directory = tempfile::tempdir().unwrap();
        let options = config(directory.path().join("storage"));
        let backend = JsonBackend::open(options.clone()).unwrap();
        let unit = owned(&backend, spec(Layout::Single, 1)).await;
        unit.write(vec![
            change("a", Some(json!("original"))),
            change("中\"", Some(json!([1, 2]))),
        ])
        .await
        .unwrap();
        assert_single_accounting(&unit);
        let rejected = unit
            .publish(
                vec![
                    change("a", None),
                    change("中\"", Some(json!(true))),
                    change("new", Some(json!("temporary"))),
                ],
                |_, _, _| Err(StorageError::Io("injected before publication".into())),
            )
            .await;
        assert!(matches!(rejected, Err(StorageError::Io(_))));
        assert_single_accounting(&unit);
        unit.write(vec![
            change("b", Some(json!({"escaped":"\n🦀"}))),
            change("missing", None),
        ])
        .await
        .unwrap();
        assert_single_accounting(&unit);
        drop(unit);
        let reopened = JsonBackend::open(options)
            .unwrap()
            .open(spec(Layout::Single, 1))
            .await
            .unwrap();
        assert_eq!(reopened.snapshot.records.len(), 3);
        assert_eq!(
            reopened.snapshot.records[&Address::record("rows", "a").unwrap()]
                .decode::<String>()
                .unwrap(),
            "original"
        );
        assert_eq!(
            reopened.snapshot.records[&Address::record("rows", "中\"").unwrap()]
                .decode::<Vec<u8>>()
                .unwrap(),
            [1, 2]
        );
        reopened
            .unit
            .write(vec![
                change("a", None),
                change("中\"", None),
                change("b", None),
            ])
            .await
            .unwrap();
        drop(reopened);
        let unit = owned(&backend, spec(Layout::Single, 1)).await;
        assert_single_accounting(&unit);
        unit.write(vec![change("next", Some(json!(false)))])
            .await
            .unwrap();
        assert_single_accounting(&unit);
    }
    fn disposable_records() -> UnitDescriptor {
        UnitDescriptor::new(
            "unit".into(),
            1,
            std::collections::BTreeSet::new(),
            BTreeMap::from([("rows".into(), RecordPolicy::BackupAndSkip)]),
            true,
            Layout::PerRecord,
        )
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn quarantine_refuses_a_substituted_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage");
        let options = config(path.clone());
        let backend = JsonBackend::open(options.clone()).unwrap();
        let unit = backend.open(disposable_records()).await.unwrap();
        unit.unit
            .write(vec![change("a", Some(json!(1)))])
            .await
            .unwrap();
        fs::rename(&path, dir.path().join("original")).unwrap();
        let other = JsonBackend::open(options).unwrap();
        let foreign = other.open(disposable_records()).await.unwrap();
        foreign
            .unit
            .write(vec![change("a", Some(json!(2)))])
            .await
            .unwrap();
        let address = Address::record("rows", "a").unwrap();
        assert_eq!(
            unit.unit.backup_record(&address).await,
            Err(StorageError::RecoveryRequired)
        );
        assert!(records::record_path(&path.join(hash(b"unit")), &address).is_file());
        assert!(!path.join(".quarantine").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_refuse_a_document_outside_the_opened_root() {
        for layout in [Layout::Single, Layout::PerRecord] {
            for combined in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("storage");
                fs::create_dir(&path).unwrap();
                let mut options = config(path.clone());
                options.consolidate_single_units = combined;
                let backend = JsonBackend::open(options.clone()).unwrap();
                // Consolidated single units read the disk only once. The backend
                // has already claimed the root before this first document load.
                if !combined || layout == Layout::PerRecord {
                    drop(backend.open(spec(layout, 1)).await.unwrap());
                }
                fs::rename(&path, dir.path().join("original")).unwrap();
                let other = JsonBackend::open(options).unwrap();
                let unit = other.open(spec(layout, 1)).await.unwrap();
                unit.unit
                    .write(vec![change("foreign", Some(json!(1)))])
                    .await
                    .unwrap();
                drop((unit, other));
                assert!(
                    matches!(
                        backend.open(spec(layout, 1)).await,
                        Err(StorageError::RecoveryRequired)
                    ),
                    "{layout:?}, consolidated = {combined}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn writes_never_publish_into_a_substituted_directory() {
        for layout in [Layout::Single, Layout::PerRecord] {
            for combined in [false, true] {
                for after_write in [false, true] {
                    let directory = tempfile::tempdir().unwrap();
                    let path = directory.path().join("storage");
                    fs::create_dir(&path).unwrap();
                    let mut options = config(path.clone());
                    options.consolidate_single_units = combined;
                    let backend = JsonBackend::open(options).unwrap();
                    let opened = backend.open(spec(layout, 1)).await.unwrap();
                    if after_write {
                        opened
                            .unit
                            .write(vec![change("a", Some(json!(1)))])
                            .await
                            .unwrap();
                    }
                    fs::rename(&path, directory.path().join("original")).unwrap();
                    fs::create_dir(&path).unwrap();
                    assert_eq!(
                        opened.unit.write(vec![change("b", Some(json!(2)))]).await,
                        Err(StorageError::RecoveryRequired)
                    );
                    assert_eq!(
                        backend.ensure_available(),
                        Err(StorageError::RecoveryRequired)
                    );
                    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
                }
            }
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn writes_reject_replaced_root_symlinks_in_both_layouts() {
        for layout in [Layout::Single, Layout::PerRecord] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("storage");
            let foreign = directory.path().join("foreign");
            std::fs::create_dir(&foreign).unwrap();
            let backend = JsonBackend::open(config(root.clone())).unwrap();
            let opened = backend.open(spec(layout, 1)).await.unwrap();
            opened
                .unit
                .write(vec![change("a", Some(json!(1)))])
                .await
                .unwrap();
            std::fs::rename(&root, directory.path().join("original")).unwrap();
            std::os::unix::fs::symlink(&foreign, &root).unwrap();
            assert!(
                opened
                    .unit
                    .write(vec![change("b", Some(json!(2)))])
                    .await
                    .is_err()
            );
            assert_eq!(std::fs::read_dir(foreign).unwrap().count(), 0);
        }
    }
    #[tokio::test]
    #[cfg(unix)]
    async fn deleting_records_rejects_a_replaced_table_parent_without_touching_its_target() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("storage");
        let backend = JsonBackend::open(config(root.clone())).unwrap();
        let opened = backend.open(spec(Layout::PerRecord, 1)).await.unwrap();
        opened
            .unit
            .write(vec![change("a", Some(json!(1)))])
            .await
            .unwrap();
        let table = root.join(hash(b"unit")).join(hash(b"rows"));
        let foreign = directory.path().join("foreign");
        std::fs::rename(&table, &foreign).unwrap();
        let record = foreign.join(format!("{}.json", hash(b"a")));
        let before = std::fs::read(&record).unwrap();
        std::os::unix::fs::symlink(&foreign, &table).unwrap();
        assert!(opened.unit.write(vec![change("a", None)]).await.is_err());
        assert_eq!(std::fs::read(record).unwrap(), before);
        assert_eq!(std::fs::read_dir(foreign).unwrap().count(), 1);
    }
    async fn owned(backend: &JsonBackend, descriptor: UnitDescriptor) -> JsonUnit {
        let owner = UnitOwner {
            backend: backend.clone(),
            _lease: backend.units.reserve(descriptor.name()).unwrap(),
            descriptor,
        };
        backend.operation.run(move || owner.load()).await.unwrap().1
    }
    #[tokio::test]
    async fn cancelled_publication_owns_the_slot_until_memory_and_disk_agree() {
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Poll, Waker},
        };
        for delete in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let config = config(root.path().join("storage"));
            let backend = JsonBackend::open(config.clone()).unwrap();
            let unit = Arc::new(owned(&backend, spec(Layout::Single, 1)).await);
            unit.write(vec![change("a", Some(json!(null)))])
                .await
                .unwrap();
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, released) = tokio::sync::oneshot::channel();
            let first = tokio::spawn({
                let unit = unit.clone();
                async move {
                    unit.publish(
                        vec![change("a", (!delete).then(|| json!(true)))],
                        move |path, root, document| {
                            entered.send(()).unwrap();
                            released.blocking_recv().unwrap();
                            io::write_single(path, root, document)
                        },
                    )
                    .await
                }
            });
            started.await.unwrap();
            first.abort();
            assert!(first.await.unwrap_err().is_cancelled());
            let mut second = pin!(unit.write(vec![change("b", Some(json!(null)))]));
            assert!(matches!(
                second
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));
            release.send(()).unwrap();
            second.await.unwrap();
            let durable = JsonBackend::open(config)
                .unwrap()
                .open(spec(Layout::Single, 1))
                .await
                .unwrap();
            let UnitState::Single(file) = &unit.state else {
                unreachable!()
            };
            let file = file.lock().unwrap();
            let records = file.data.records.as_ref();
            assert_eq!(durable.snapshot.records.len(), records.len());
            for (address, value) in records {
                assert_eq!(
                    durable.snapshot.records[address].as_bytes(),
                    value.as_bytes()
                );
            }
            assert_eq!(records.len(), if delete { 1 } else { 2 });
        }
    }
    #[tokio::test]
    async fn post_replace_failure_fences_all_units_until_reopen() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path().join("storage"));
        let backend = JsonBackend::open(config.clone()).unwrap();
        let first = owned(&backend, spec(Layout::Single, 1)).await;
        let other_spec = UnitDescriptor::new(
            "other".into(),
            1,
            std::collections::BTreeSet::new(),
            spec(Layout::Single, 1).tables().clone(),
            false,
            Layout::PerRecord,
        )
        .unwrap();
        let other = backend.open(other_spec).await.unwrap();
        first
            .write(vec![change("a", Some(json!(null)))])
            .await
            .unwrap();
        let result = first
            .publish(
                vec![change("a", Some(json!(true)))],
                |path, root, document| {
                    io::write_single_with_sync(path, root, document, |_| {
                        Err(std::io::Error::other("injected sync"))
                    })
                },
            )
            .await;
        assert!(matches!(result, Err(StorageError::OutcomeUnknown(_))));
        assert_eq!(
            other.unit.ensure_available(),
            Err(StorageError::RecoveryRequired)
        );
        assert_eq!(
            other.unit.write(vec![change("b", Some(json!(1)))]).await,
            Err(StorageError::RecoveryRequired)
        );
        assert!(matches!(
            backend.open(spec(Layout::Single, 1)).await,
            Err(StorageError::RecoveryRequired)
        ));
        let reopened = JsonBackend::open(config)
            .unwrap()
            .open(spec(Layout::Single, 1))
            .await
            .unwrap();
        assert!(
            reopened.snapshot.records[&Address::record("rows", "a").unwrap()]
                .decode::<bool>()
                .unwrap()
        );
    }
    #[tokio::test]
    async fn rejected_encoding_preserves_file_and_generation_admission() {
        for layout in [Layout::Single, Layout::PerRecord] {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path().join("storage"));
            config.maximum_document_bytes = 256;
            let backend = JsonBackend::open(config).unwrap();
            let opened = backend.open(spec(layout, 1)).await.unwrap();
            opened
                .unit
                .write(vec![change("a", Some(json!(true)))])
                .await
                .unwrap();
            assert!(matches!(
                opened
                    .unit
                    .write(vec![change("a", Some(json!("x".repeat(512))))])
                    .await,
                Err(StorageError::InvalidInput(_))
            ));
            opened.unit.ensure_available().unwrap();
            drop(opened);
            let opened = backend.open(spec(layout, 1)).await.unwrap();
            assert!(
                opened.snapshot.records[&Address::record("rows", "a").unwrap()]
                    .decode::<bool>()
                    .unwrap()
            );
        }
    }
    #[tokio::test]
    async fn accepted_depth_survives_reopen_in_both_layouts() {
        for layout in [Layout::Single, Layout::PerRecord] {
            let root = tempfile::tempdir().unwrap();
            let config = config(root.path().join("storage"));
            let backend = JsonBackend::open(config.clone()).unwrap();
            let opened = backend.open(spec(layout, 1)).await.unwrap();
            let mut value = json!(null);
            for depth in 1..rsi_storage::MAXIMUM_STORAGE_VALUE_DEPTH {
                value = if depth % 2 == 0 {
                    json!({"child":value})
                } else {
                    json!([value])
                };
            }
            opened
                .unit
                .write(vec![change("a", Some(value.clone()))])
                .await
                .unwrap();
            assert!(EncodedValue::encode(&json!([value.clone()])).is_err());
            drop(opened);
            let reopened = JsonBackend::open(config)
                .unwrap()
                .open(spec(layout, 1))
                .await
                .unwrap();
            assert_eq!(
                reopened.snapshot.records[&Address::record("rows", "a").unwrap()]
                    .decode::<serde_json::Value>()
                    .unwrap(),
                value
            );
        }
    }
    #[tokio::test]
    async fn absent_delete_does_not_materialize_and_read_does_not_restamp() {
        for layout in [Layout::Single, Layout::PerRecord] {
            let root = tempfile::tempdir().unwrap();
            let backend = JsonBackend::open(config(root.path().join("storage"))).unwrap();
            let opened = backend.open(spec(layout, 1)).await.unwrap();
            opened
                .unit
                .write(vec![change("missing", None)])
                .await
                .unwrap();
            assert!(!backend.root.path.exists());
            opened
                .unit
                .write(vec![change("a", Some(json!(true)))])
                .await
                .unwrap();
            drop(opened);
            let next = UnitDescriptor::new(
                "unit".into(),
                2,
                [1].into(),
                spec(layout, 1).tables().clone(),
                true,
                layout,
            )
            .unwrap();
            let path = if layout == Layout::Single {
                backend.root.path.join(format!("{}.json", hash(b"unit")))
            } else {
                records::record_path(
                    &backend.root.path.join(hash(b"unit")),
                    &Address::record("rows", "a").unwrap(),
                )
            };
            let before = fs::read(&path).unwrap();
            let opened = backend.open(next.clone()).await.unwrap();
            opened
                .unit
                .write(vec![change("missing", None)])
                .await
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
            opened
                .unit
                .write(vec![change("b", Some(json!(false)))])
                .await
                .unwrap();
            if layout == Layout::PerRecord {
                assert_eq!(fs::read(&path).unwrap(), before);
            }
            drop(opened);
            backend.open(next).await.unwrap();
        }
    }
    #[test]
    fn failed_delete_staging_restores_every_moved_source() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("a.json");
        fs::write(&first, b"original").unwrap();
        assert!(matches!(
            records::delete_many([first.clone(), root.path().join("absent.json")].into_iter()),
            Err(StorageError::Io(_))
        ));
        assert_eq!(fs::read(&first).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
    #[tokio::test]
    async fn only_disposable_syntax_and_values_are_backed_up_with_original_bytes() {
        let root = tempfile::tempdir().unwrap();
        let backend = JsonBackend::open(config(root.path().join("storage"))).unwrap();
        let disposable = disposable_records();
        let opened = backend.open(disposable.clone()).await.unwrap();
        opened
            .unit
            .write(vec![change("bad", Some(json!(3)))])
            .await
            .unwrap();
        drop(opened);
        let path = records::record_path(
            &backend.root.path.join(hash(b"unit")),
            &Address::record("rows", "bad").unwrap(),
        );
        fs::write(&path, b"{broken").unwrap();
        let opened = backend.open(disposable.clone()).await.unwrap();
        assert!(opened.snapshot.records.is_empty());
        assert_eq!(opened.snapshot.recoveries.len(), 1);
        assert_eq!(
            fs::read(&opened.snapshot.recoveries[0].backup).unwrap(),
            b"{broken"
        );
        assert!(!path.exists());
        opened
            .unit
            .write(vec![change("bad", Some(json!(4)))])
            .await
            .unwrap();
        drop(opened);
        let valid = fs::read_to_string(&path).unwrap();
        for bad in [
            valid.replace("\"version\":1", "\"version\":9"),
            valid.replace("\"unit\":\"unit\"", "\"unit\":\"other\""),
            valid.replace("\"key\":\"bad\"", "\"key\":\"misplaced\""),
            valid.replace("\"table\":\"rows\"", "\"table\":\"other\""),
        ] {
            fs::write(&path, &bad).unwrap();
            assert!(backend.open(disposable.clone()).await.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        fs::write(&path, &valid).unwrap();
        let global = backend.root.path.join(hash(b"unit")).join("global.json");
        fs::rename(&path, &global).unwrap();
        assert!(matches!(
            backend.open(disposable).await,
            Err(StorageError::Corrupt(_))
        ));
        assert_eq!(fs::read_to_string(global).unwrap(), valid);
        assert_eq!(
            fs::read_dir(backend.root.path.join(".quarantine"))
                .unwrap()
                .count(),
            1
        );
    }
    #[tokio::test]
    async fn interrupted_empty_materialization_can_be_opened_without_importing_records() {
        let root = tempfile::tempdir().unwrap();
        let backend = JsonBackend::open(config(root.path().join("storage"))).unwrap();
        let unit_root = backend.root.path.join(hash(b"unit"));
        io::publication_directory(&unit_root).unwrap();
        fs::write(unit_root.join(".unit.json.1.1.tmp"), b"incomplete").unwrap();
        let opened = backend.open(spec(Layout::PerRecord, 1)).await.unwrap();
        assert!(opened.snapshot.records.is_empty());
        opened
            .unit
            .write(vec![change("a", Some(json!(true)))])
            .await
            .unwrap();
        drop(opened);
        assert_eq!(
            backend
                .open(spec(Layout::PerRecord, 1))
                .await
                .unwrap()
                .snapshot
                .records
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn consolidated_units_share_snapshots_isolate_records_and_fence_uncertain_sync() {
        let root = tempfile::tempdir().unwrap();
        let storage_root = root.path().join("consolidated");
        let mut cfg = config(storage_root.clone());
        cfg.consolidate_single_units = true;
        cfg.maximum_document_bytes = 32 * 1024 * 1024;

        let per_record_spec = UnitDescriptor::new(
            "disposable".into(),
            1,
            std::collections::BTreeSet::new(),
            BTreeMap::from([("rows".into(), RecordPolicy::BackupAndSkip)]),
            true,
            Layout::PerRecord,
        )
        .unwrap();

        let backend = JsonBackend::open(cfg.clone()).unwrap();
        // Absent root stays absent until first write.
        assert!(!storage_root.exists());

        let alpha = backend.open(named_single("alpha")).await.unwrap();
        let beta = backend.open(named_single("beta")).await.unwrap();
        let per_record = backend.open(per_record_spec).await.unwrap();
        assert!(!storage_root.exists());

        alpha
            .unit
            .write(vec![change("k1", Some(json!("v1")))])
            .await
            .unwrap();
        beta.unit
            .write(vec![change("k2", Some(json!(42)))])
            .await
            .unwrap();
        per_record
            .unit
            .write(vec![change("p1", Some(json!("ok")))])
            .await
            .unwrap();

        assert!(storage_root.join(consolidated::STORE_FILE_NAME).is_file());
        assert!(storage_root.join(io::WRITER_LOCK_FILE).is_file());
        assert_eq!(
            fs::metadata(storage_root.join(io::WRITER_LOCK_FILE))
                .unwrap()
                .len(),
            0
        );

        // Concurrent backend on the same consolidated root is blocked by `.writer.lock`.
        assert!(matches!(
            JsonBackend::open(cfg.clone()),
            Err(StorageError::Io(_))
        ));

        // Backup-and-skip on Layout::PerRecord continues to isolate corrupt records independently.
        let backup = per_record
            .unit
            .backup_record(&Address::record("rows", "p1").unwrap())
            .await
            .unwrap();
        assert!(backup.is_file());

        // Pre-replacement write failure rolls back in-memory state without fencing other units.
        drop(alpha);
        let saved = backend.open(named_single("alpha")).await.unwrap().snapshot;
        let other = backend.open(named_single("alpha")).await.unwrap().snapshot;
        assert!(Arc::ptr_eq(&saved.records, &other.records));
        let alpha_unit = owned(&backend, named_single("alpha")).await;
        let rejected = alpha_unit
            .publish(vec![change("k1", Some(json!("rolled-back")))], |_, _, _| {
                Err(StorageError::Io("injected pre-replace".into()))
            })
            .await;
        assert!(matches!(rejected, Err(StorageError::Io(_))));
        assert!(beta.unit.ensure_available().is_ok());
        drop(alpha_unit);
        let key = Address::record("rows", "k1").unwrap();
        let restored = backend.open(named_single("alpha")).await.unwrap().snapshot;
        assert_eq!(restored.records[&key].as_bytes(), br#""v1""#);

        // Post-replacement directory sync failure returns OutcomeUnknown and fences all units.
        let alpha_unit = owned(&backend, named_single("alpha")).await;
        let uncertain = alpha_unit
            .publish(
                vec![change("k1", Some(json!("uncertain")))],
                |path, root, doc| {
                    io::write_single_with_sync(path, root, doc, |_| {
                        Err(std::io::Error::other("injected dir sync"))
                    })
                },
            )
            .await;
        assert!(matches!(uncertain, Err(StorageError::OutcomeUnknown(_))));
        assert_eq!(
            beta.unit.ensure_available(),
            Err(StorageError::RecoveryRequired)
        );
        assert_eq!(
            beta.unit.write(vec![change("k3", Some(json!(1)))]).await,
            Err(StorageError::RecoveryRequired)
        );
        drop((alpha_unit, beta, per_record, backend));

        let reopened = JsonBackend::open(cfg).unwrap();
        let alpha = reopened.open(named_single("alpha")).await.unwrap();
        assert_eq!(saved.records[&key].as_bytes(), br#""v1""#);
        assert_eq!(restored.records[&key].as_bytes(), br#""v1""#);
        assert_eq!(alpha.snapshot.records[&key].as_bytes(), br#""uncertain""#);
    }

    #[tokio::test]
    async fn consolidated_writes_preserve_unopened_unit_bytes_even_after_version_rejection() {
        let root = tempfile::tempdir().unwrap();
        let storage_root = root.path().join("consolidated");
        let mut cfg = config(storage_root.clone());
        cfg.consolidate_single_units = true;
        let writer = JsonBackend::open(cfg.clone()).unwrap();
        let beta = writer.open(named_single("beta")).await.unwrap();
        beta.unit
            .write(vec![change("k2", Some(json!(42)))])
            .await
            .unwrap();
        drop((writer, beta));
        let store_path = storage_root.join(consolidated::STORE_FILE_NAME);
        let mut raw: serde_json::Value =
            serde_json::from_slice(&fs::read(&store_path).unwrap()).unwrap();
        raw["units"]["beta"]["version"] = json!(99);
        let unopened = serde_json::to_string_pretty(&raw["units"]["beta"]).unwrap();
        let document = serde_json::to_string(&raw)
            .unwrap()
            .replace(&raw["units"]["beta"].to_string(), &unopened);
        fs::write(&store_path, document).unwrap();

        let reopened = JsonBackend::open(cfg.clone()).unwrap();
        let alpha2 = reopened.open(named_single("alpha")).await.unwrap();
        assert!(matches!(
            reopened.open(named_single("beta")).await,
            Err(StorageError::DomainVersionMismatch { .. })
        ));
        // Untouched unopened unit bytes stay preserved when alpha writes.
        alpha2
            .unit
            .write(vec![change("k1", Some(json!("preserved")))])
            .await
            .unwrap();
        let after: serde_json::Value =
            serde_json::from_slice(&fs::read(&store_path).unwrap()).unwrap();
        assert_eq!(after["units"]["beta"]["version"], json!(99));
        assert!(fs::read_to_string(&store_path).unwrap().contains(&unopened));
    }

    #[tokio::test]
    async fn consolidated_store_measures_small_update_with_8192_navigation_records() {
        let root = tempfile::tempdir().unwrap();
        let storage_root = root.path().join("nav-bench");
        let mut cfg = config(storage_root.clone());
        cfg.consolidate_single_units = true;
        cfg.maximum_document_bytes = MAXIMUM_DOCUMENT_BYTES;
        let backend = JsonBackend::open(cfg).unwrap();

        let nav_spec = UnitDescriptor::new(
            "rsi.navigation".into(),
            1,
            std::collections::BTreeSet::new(),
            BTreeMap::from([("metadata".into(), RecordPolicy::Reject)]),
            true,
            Layout::Single,
        )
        .unwrap();
        let settings_spec = UnitDescriptor::new(
            "rsi.workspace-default".into(),
            1,
            std::collections::BTreeSet::new(),
            BTreeMap::new(),
            true,
            Layout::Single,
        )
        .unwrap();

        let nav = backend.open(nav_spec).await.unwrap();
        let settings = backend.open(settings_spec).await.unwrap();

        let mutations: Vec<Mutation> = (0..8_192_u32)
            .map(|idx| Mutation {
                address: Address::record("metadata", format!("sess-{idx:05}")).unwrap(),
                value: Some(
                    EncodedValue::encode(&json!({
                        "workspace": "ws-default",
                        "title": format!("Session {idx}"),
                        "pinned": false,
                        "archived": false
                    }))
                    .unwrap(),
                ),
            })
            .collect();
        nav.unit.write(mutations).await.unwrap();
        settings
            .unit
            .write(vec![Mutation {
                address: Address::global(),
                value: Some(EncodedValue::encode(&json!("ws-default")).unwrap()),
            }])
            .await
            .unwrap();
        let store_bytes = fs::metadata(storage_root.join(consolidated::STORE_FILE_NAME))
            .unwrap()
            .len();
        // Verify exact serialized document fits cleanly and log measured write bytes.
        assert!(store_bytes > 500_000 && store_bytes < 4 * 1024 * 1024);
        eprintln!(
            "consolidated_store 8192 navigation records + 1 small setting update write bytes: {store_bytes}"
        );
    }

    #[tokio::test]
    async fn withdrawing_consolidated_backend_releases_writer_lock_despite_retained_closed_unit() {
        let root = tempfile::tempdir().unwrap();
        let storage_root = root.path().join("withdrawn");
        let mut cfg = config(storage_root);
        cfg.consolidate_single_units = true;
        let backend = JsonBackend::open(cfg.clone()).unwrap();
        let opened = backend.open(spec(Layout::Single, 1)).await.unwrap();
        opened
            .unit
            .write(vec![change("k1", Some(json!("v1")))])
            .await
            .unwrap();
        assert!(JsonBackend::open(cfg.clone()).is_err());

        backend.operation.close().await;
        backend.release_writer_lock();

        // Even while `opened.unit` is still alive in scope, closed generation rejects writes
        // and a fresh backend can immediately acquire `.writer.lock` and read/write `store.json`.
        assert!(matches!(
            opened
                .unit
                .write(vec![change("k2", Some(json!("v2")))])
                .await,
            Err(StorageError::BackendUnavailable(_))
        ));
        let reopened = JsonBackend::open(cfg).unwrap();
        let reopened_unit = reopened.open(spec(Layout::Single, 1)).await.unwrap();
        assert_eq!(reopened_unit.snapshot.records.len(), 1);
        reopened_unit
            .unit
            .write(vec![change("k2", Some(json!("v2")))])
            .await
            .unwrap();
        drop(opened);
    }
}
