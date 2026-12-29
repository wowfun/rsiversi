use rsi_workspace_protocol::WorkspaceId;

#[test]
fn display_titles_use_the_registered_host_path_syntax() {
    use rsi_workspace_protocol::{ExecutionCoordinates, ExecutionLocation, WorkspaceRecord};
    for (path, title) in [
        ("/", "/"),
        ("/project", "project"),
        (r"/project/one\two", r"one\two"),
        (r"C:\", r"C:\"),
        ("C:/", "C:/"),
        (r"D:\work\项目", "项目"),
        (r"\\server\share", "share"),
        (r"\\?\UNC\server\share\project", "project"),
    ] {
        let coordinates = ExecutionCoordinates::new(ExecutionLocation::Local, path).unwrap();
        let row = WorkspaceRecord::new(WorkspaceId::from_bytes([1; 32]), coordinates);
        assert_eq!(row.display_title(), title);
    }
}

#[test]
fn workspace_identity_includes_the_machine_and_accepts_foreign_local_paths() {
    use rsi_workspace_protocol::{ExecutionCoordinates, ExecutionLocation};
    let local = ExecutionCoordinates::new(ExecutionLocation::Local, "/project").unwrap();
    let remote = |hex: &str| {
        ExecutionCoordinates::new(
            ExecutionLocation::Ssh {
                target: serde_json::from_value(serde_json::json!(hex.repeat(32))).unwrap(),
            },
            "/project",
        )
        .unwrap()
    };
    let ids = [local, remote("a"), remote("b")]
        .map(|coordinates| rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coordinates));
    assert_eq!(
        ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
        3
    );
    let windows = ExecutionCoordinates::new(ExecutionLocation::Local, r"C:\project").unwrap();
    assert_eq!(
        rsi_workspace_protocol::WorkspaceKey::from_coordinates(&windows),
        rsi_workspace_protocol::WorkspaceKey::from_canonical_path(std::path::Path::new(
            windows.path()
        ))
        .unwrap()
    );
}

#[test]
fn deserialization_rejects_noncanonical_workspace_identities() {
    for value in [
        String::new(),
        "x".repeat(64),
        "A".repeat(64),
        "a".repeat(63),
        "a".repeat(65),
    ] {
        assert!(serde_json::from_value::<WorkspaceId>(serde_json::json!(value)).is_err());
    }
    assert_eq!(WorkspaceId::from_bytes([1; 32]).as_str(), "01".repeat(32));
    let value = "0123456789abcdef".repeat(4);
    let identity: WorkspaceId = serde_json::from_value(serde_json::json!(value)).unwrap();
    assert_eq!(identity.as_str(), value);
    assert!(std::ptr::eq(identity.as_str(), identity.clone().as_str()));
    assert_eq!(
        serde_json::to_value(identity).unwrap(),
        serde_json::json!(value)
    );
}

#[test]
fn custom_names_are_bounded_and_absent_metadata_stays_unknown() {
    use rsi_workspace_protocol::{
        ExecutionCoordinates, ExecutionLocation, WorkspaceName, WorkspaceRecord,
    };
    for name in [
        String::new(),
        " padded ".into(),
        "line\nbreak".into(),
        "a".repeat(257),
        "中".repeat(86),
    ] {
        assert!(serde_json::from_value::<WorkspaceName>(serde_json::json!(name)).is_err());
    }
    WorkspaceName::parse("项目 Project").unwrap();
    let coordinates = ExecutionCoordinates::new(
        ExecutionLocation::Local,
        if cfg!(windows) {
            "C:/project"
        } else {
            "/project"
        },
    )
    .unwrap();
    let record: WorkspaceRecord = serde_json::from_value(
        serde_json::json!({"id":"a".repeat(64),"coordinates":coordinates,"environment_revision":1}),
    )
    .unwrap();
    record.validate().unwrap();
    assert!(record.name.is_none());
    assert!(record.created_at_ms.is_none());
    assert!(record.renamed_at_ms.is_none());
    assert!(record.extra_paths.is_empty());
    let mut value = serde_json::to_value(&record).unwrap();
    assert!(value.get("extra_paths").is_none());
    value
        .as_object_mut()
        .unwrap()
        .remove("environment_revision");
    assert!(serde_json::from_value::<WorkspaceRecord>(value).is_err());
    let mut record = record;
    for paths in [
        vec![record.coordinates.path().to_owned()],
        vec![".".into()],
        vec!["/a".into(), "/a".into()],
        (0..16).map(|n| format!("/{n}")).collect(),
    ] {
        record.extra_paths = paths;
        assert!(record.validate().is_err());
    }
    record.extra_paths.clear();
    record.environment_revision = 0;
    assert!(record.validate().is_err());
}

#[test]
fn external_records_bound_paths_and_keep_host_paths_opaque() {
    use rsi_workspace_protocol::{
        MAXIMUM_WORKSPACE_PATH_BYTES, WorkspaceRecord, validate_workspace_path,
    };
    let path = std::path::PathBuf::from(r"C:\server\project");
    let mut record = WorkspaceRecord {
        extra_paths: Vec::new(),
        environment_revision: 1,
        name: None,
        created_at_ms: None,
        renamed_at_ms: None,
        id: WorkspaceId::parse("b".repeat(64)).unwrap(),
        coordinates: rsi_workspace_protocol::ExecutionCoordinates::new(
            rsi_workspace_protocol::ExecutionLocation::Local,
            path.to_str().unwrap(),
        )
        .unwrap(),
    };
    record.validate().unwrap();
    record.renamed_at_ms = Some(u64::MAX);
    assert!(record.validate().is_err());
    record.renamed_at_ms = None;
    record.id = WorkspaceId::parse("a".repeat(64)).unwrap();
    assert!(record.validate().is_ok());
    for path in [
        String::new(),
        "a\0b".into(),
        "a".repeat(MAXIMUM_WORKSPACE_PATH_BYTES + 1),
    ] {
        assert!(validate_workspace_path(std::path::Path::new(&path)).is_err());
    }
    for path in ["relative", "/a/../b", "/a//b"] {
        assert!(
            rsi_workspace_protocol::WorkspaceKey::from_canonical_path(std::path::Path::new(path))
                .is_err()
        );
    }
}

#[test]
fn order_seed_bounds_complete_membership_and_rejects_partial_or_misbound_wire_values() {
    use rsi_workspace_protocol::{ExecutionCoordinates, ExecutionLocation, WorkspaceOrderSeed};
    let mut records = (0..1025)
        .map(|index| {
            workspace_record(
                ExecutionCoordinates::new(ExecutionLocation::Local, format!("/w{index}")).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    records.sort_by(|a, b| a.id.cmp(&b.id));
    let seed = WorkspaceOrderSeed::from_records(&records[..65]);
    seed.validate().unwrap();
    let WorkspaceOrderSeed::Available { records: complete } = seed else {
        panic!("65 fit")
    };
    assert_eq!(complete, records[..65]);
    assert!(matches!(
        WorkspaceOrderSeed::from_records(&records),
        WorkspaceOrderSeed::TooLarge {}
    ));
    let long = workspace_record(
        ExecutionCoordinates::new(ExecutionLocation::Local, format!("/{}", "x".repeat(16000)))
            .unwrap(),
    );
    assert!(matches!(
        WorkspaceOrderSeed::from_records(std::iter::repeat_n(&long, 9)),
        WorkspaceOrderSeed::TooLarge {}
    ));
    let mut duplicate = complete.clone();
    duplicate.insert(1, complete[0].clone());
    assert!(
        WorkspaceOrderSeed::Available { records: duplicate }
            .validate()
            .is_err()
    );
    let mut misbound = complete;
    misbound[0].coordinates = misbound[1].coordinates.clone();
    assert!(
        WorkspaceOrderSeed::Available { records: misbound }
            .validate()
            .is_err()
    );
    assert!(
        serde_json::from_value::<WorkspaceOrderSeed>(
            serde_json::json!({"kind":"too_large","records":[]})
        )
        .is_err()
    );
}

#[test]
fn order_seed_builder_and_validator_agree_with_encoded_envelope_at_the_byte_limit() {
    use rsi_workspace_protocol::{ExecutionCoordinates, ExecutionLocation, WorkspaceOrderSeed};
    // Escaped path bytes exercise actual JSON size, not character or path length.
    let mut records = (0..24)
        .map(|index| {
            workspace_record(
                ExecutionCoordinates::new(
                    ExecutionLocation::Local,
                    format!("/w{index}{}", "\"界".repeat(1500)),
                )
                .unwrap(),
            )
        })
        .collect::<Vec<_>>();
    records.sort_by(|a, b| a.id.cmp(&b.id));
    let mut saw_oversized = false;
    for count in 0..=records.len() {
        let raw = WorkspaceOrderSeed::Available {
            records: records[..count].to_vec(),
        };
        let fits = serde_json::to_vec(&raw).unwrap().len() <= 128 * 1024;
        assert_eq!(raw.validate().is_ok(), fits);
        assert_eq!(
            matches!(
                WorkspaceOrderSeed::from_records(&records[..count]),
                WorkspaceOrderSeed::Available { .. }
            ),
            fits
        );
        saw_oversized |= !fits;
    }
    assert!(saw_oversized);
}

fn workspace_record(
    coordinates: rsi_workspace_protocol::ExecutionCoordinates,
) -> rsi_workspace_protocol::WorkspaceRecord {
    let key = rsi_workspace_protocol::WorkspaceKey::from_coordinates(&coordinates);
    rsi_workspace_protocol::WorkspaceRecord::new(
        rsi_workspace_protocol::WorkspaceId::parse(key.as_str()).unwrap(),
        coordinates,
    )
}
