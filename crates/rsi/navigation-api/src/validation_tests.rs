use super::*;

#[test]
fn directory_matches_unicode_expansions_and_preserves_contextual_case() {
    let id = SessionId::new("X").unwrap();
    assert!(matches_query("x", &id, None, None));
    assert!(!matches_query("xy", &id, Some("x"), Some("/")));
    assert!(matches_query("i\u{307}", &id, Some("İ"), None));
    assert!(matches_query("/i\u{307}", &id, None, Some("/İ")));
    assert!(matches_query("ος", &id, Some("ΟΣ"), None));
    assert!(!matches_query("οσ", &id, Some("ΟΣ"), None));
}

#[test]
fn operation_envelopes_admit_maximal_identifiers_and_escaped_small_requests() {
    use serde_json::json;
    let session = SessionId::new("s".repeat(256)).unwrap();
    let filter = NavigationFilter {
        // Three UTF-8 bytes per UTF-16 unit is the largest valid JSON string here.
        query: "界".repeat(500),
        archived: Some(false),
        workspace: WorkspaceFilter::Registered {
            id: WorkspaceId::parse("a".repeat(64)).unwrap(),
        },
    };
    filter.validate().unwrap();
    let cursor = NavigationCursor {
        filter: filter.clone(),
        host_epoch: HostEpoch::from_bytes([1; 16]),
        metadata_revision: u64::MAX.to_string(),
        token: "a".repeat(32),
        after: Some(ActivityCursor {
            last_activity_ms: u64::MAX,
            session_id: session.clone(),
        }),
    };
    let metadata = SessionMetadata {
        title: Some("\"".repeat(256)),
        ..Default::default()
    };
    metadata.validate().unwrap();
    let summaries = SummaryRequest {
        sessions: (0..64)
            .map(|i| SessionId::new(format!("{i:02}{}", "s".repeat(254))).unwrap())
            .collect(),
        metadata_revision: Some(u64::MAX.to_string()),
    };
    summaries.validate().unwrap();
    let coordinates = rsi_agent_session_protocol::ExecutionCoordinates::new(
        rsi_agent_session_protocol::ExecutionLocation::Local,
        format!("/{}", "\"".repeat(16 * 1024 - 1)),
    )
    .unwrap();
    let order = serde_json::to_value(OrderScope::Coordinates { coordinates }).unwrap();
    let summaries = serde_json::to_value(summaries).unwrap();
    for (operation, value) in [
        (
            NavigationOperation::Query,
            json!({"filter":filter,"after":cursor}),
        ),
        (
            NavigationOperation::Pin,
            json!(PinRequest {
                session: session.clone(),
                pinned: true
            }),
        ),
        (
            NavigationOperation::Archive,
            json!({"session":session,"action":"stop_and_archive"}),
        ),
        (
            NavigationOperation::Replace,
            json!({"session":session,"expected_revision":u64::MAX.to_string(),"metadata":metadata}),
        ),
        (
            NavigationOperation::Rename,
            json!({"session":session,"expected_title":metadata.title,"title":metadata.title}),
        ),
        (NavigationOperation::Summaries, summaries.clone()),
        (NavigationOperation::OrderSeed, order.clone()),
    ] {
        assert!(
            rsi_api_protocol::measure_json(&value, operation.spec().maximum_request_bytes).is_ok(),
            "{operation:?}"
        );
    }
    assert!(
        rsi_api_protocol::measure_json(
            &summaries,
            NavigationOperation::Query.spec().maximum_request_bytes
        )
        .is_err()
    );
    assert!(
        rsi_api_protocol::measure_json(
            &order,
            NavigationOperation::Replace.spec().maximum_request_bytes
        )
        .is_err()
    );
}
#[test]
fn navigation_search_bounds_unicode_at_complete_utf16_units() {
    let mut filter = NavigationFilter {
        query: "🌿".repeat(250),
        ..Default::default()
    };
    assert!(filter.validate().is_ok());
    filter.query.push('a');
    assert!(filter.validate().is_err());
    filter.query = "hidden\0suffix".into();
    assert!(filter.validate().is_err());
}
fn fixture() -> (NavigationPage, NavigationFilter, HostEpoch) {
    let id = SessionId::new("session").unwrap();
    let key = ActivityCursor {
        last_activity_ms: 2,
        session_id: id.clone(),
    };
    (
        NavigationPage {
            can_archive: true,
            pins: Vec::new(),
            metadata_revision: "1".into(),
            newest: Some(key),
            entries: vec![NavigationEntry {
                blank: false,
                session: id,
                created_at_ms: "1".into(),
                last_activity_ms: "2".into(),
                location: rsi_agent_session_protocol::ExecutionLocation::Local,
                path: "/project".into(),
                working_directory: None,
                workspace: None,
                schedule: None,
                metadata: SessionMetadata::default(),
            }],
            scanned: 1,
            next: None,
        },
        NavigationFilter::default(),
        HostEpoch::from_bytes([1; 16]),
    )
}
#[test]
fn full_navigation_page_fits_with_escaped_original_and_changed_paths() {
    let (mut page, filter, epoch) = fixture();
    let mut entry = page.entries.pop().unwrap();
    entry.path = format!(
        "/{}",
        "\u{1}".repeat(rsi_agent_session_protocol::MAXIMUM_WORKSPACE_PATH_BYTES - 1)
    );
    entry.working_directory = Some(entry.path.clone());
    for index in (0..64).rev() {
        entry.session = SessionId::new(format!("session-{index:02}")).unwrap();
        page.entries.push(entry.clone());
    }
    page.scanned = 64;
    page.newest.as_mut().unwrap().session_id = page.entries[0].session.clone();
    validation::page(&page, &filter, None, &epoch).unwrap();
    let len = serde_json::to_vec(&page).unwrap().len();
    assert!(len > 12 * 1024 * 1024);
    assert!(len <= NavigationOperation::Summaries.spec().maximum_response_bytes);
    // Up to four ordinary batches and one complete pin set.
    assert!(5 * len + 64 * 64 <= NavigationOperation::Query.spec().maximum_response_bytes);
}

#[test]
fn remote_page_rejects_wrong_scope_order_and_impossible_activity() {
    let (valid, filter, epoch) = fixture();
    validation::page(&valid, &filter, None, &epoch).unwrap();
    // Registration identities are opaque; the server owns their coordinate mapping.
    let mut registered = valid.clone();
    registered.entries[0].workspace = Some(WorkspaceId::parse("a".repeat(64)).unwrap());
    validation::page(&registered, &filter, None, &epoch).unwrap();
    registered.entries[0].working_directory = Some("/changed".into());
    validation::page(&registered, &filter, None, &epoch).unwrap();
    for bad in 0..8 {
        let mut page = valid.clone();
        match bad {
            0 => page.scanned = 257,
            1 => page.entries[0].last_activity_ms = "0".into(),
            2 => page.entries[0].created_at_ms = "01".into(),
            3 => page.entries[0].path = "relative".into(),
            4 => {
                page.entries[0].metadata.pinned = true;
                page.entries[0].metadata.archived = true;
            }
            5 => {
                page.entries.push(page.entries[0].clone());
                page.scanned = 2;
            }
            6 => page.newest.as_mut().unwrap().last_activity_ms = 1,
            7 => page.entries[0].working_directory = Some("relative".into()),
            _ => unreachable!(),
        }
        assert!(
            validation::page(&page, &filter, None, &epoch).is_err(),
            "case {bad}"
        );
    }
    let cursor = NavigationCursor {
        filter: filter.clone(),
        host_epoch: epoch.clone(),
        metadata_revision: "1".into(),
        token: "b".repeat(32),
        after: valid.newest.clone(),
    };
    assert!(validation::page(&valid, &filter, Some(&cursor), &epoch).is_err());
    let mut wrong_search = filter.clone();
    wrong_search.query = "no match".into();
    assert!(validation::page(&valid, &wrong_search, None, &epoch).is_err());
}
#[test]
fn pins_are_unique_across_partitions_and_only_appear_on_the_first_page() {
    let (mut page, filter, epoch) = fixture();
    let mut entry = page.entries[0].clone();
    entry.metadata.pinned = true;
    page.pins.push(PinnedEntry::Available { entry });
    assert!(validation::page(&page, &filter, None, &epoch).is_err());
    page.entries.clear();
    validation::page(&page, &filter, None, &epoch).unwrap();
    let cursor = NavigationCursor {
        filter: filter.clone(),
        host_epoch: epoch.clone(),
        metadata_revision: page.metadata_revision.clone(),
        token: "1".repeat(32),
        after: None,
    };
    assert!(validation::page(&page, &filter, Some(&cursor), &epoch).is_err());
    page.pins.push(page.pins[0].clone());
    assert!(validation::page(&page, &filter, None, &epoch).is_err());
}

#[test]
fn pins_validate_machine_paths_and_partition_order() {
    let (mut page, filter, epoch) = fixture();
    page.entries[0].metadata.pinned = true;
    let mut more_recent = page.entries[0].clone();
    more_recent.session = SessionId::new("later-activity").unwrap();
    more_recent.last_activity_ms = "3".into();
    page.pins = vec![
        PinnedEntry::Available {
            entry: page.entries.remove(0),
        },
        PinnedEntry::Available { entry: more_recent },
    ];
    validation::page(&page, &filter, None, &epoch).unwrap();
    let PinnedEntry::Available { entry } = &mut page.pins[0] else {
        unreachable!()
    };
    entry.path = r"C:\project".into();
    validation::page(&page, &filter, None, &epoch).unwrap();
    let PinnedEntry::Available { entry } = &mut page.pins[0] else {
        unreachable!()
    };
    entry.location = rsi_agent_session_protocol::ExecutionLocation::Ssh {
        target: serde_json::from_value(serde_json::json!("a".repeat(32))).unwrap(),
    };
    assert!(validation::page(&page, &filter, None, &epoch).is_err());
}

#[test]
fn opaque_continuations_preserve_visible_order_without_disclosing_hidden_newest_or_cuts() {
    let (mut page, filter, epoch) = fixture();
    page.newest = None;
    let previous = NavigationCursor {
        filter: filter.clone(),
        host_epoch: epoch.clone(),
        metadata_revision: "1".into(),
        token: "a".repeat(32),
        after: None,
    };
    page.next = Some(NavigationCursor {
        token: "b".repeat(32),
        after: Some(ActivityCursor {
            last_activity_ms: 2,
            session_id: SessionId::new("session").unwrap(),
        }),
        ..previous.clone()
    });
    validation::page(&page, &filter, Some(&previous), &epoch).unwrap();
    let mut empty = page.clone();
    empty.entries.clear();
    empty.next.as_mut().unwrap().after = None;
    validation::page(&empty, &filter, Some(&previous), &epoch).unwrap();
    empty.next.as_mut().unwrap().token = previous.token.clone();
    assert!(validation::page(&empty, &filter, Some(&previous), &epoch).is_err());
}

#[test]
fn page_with_limit_bounds_max_entries_to_256() {
    let (page, filter, epoch) = fixture();
    validation::page_with_limit(&page, &filter, None, &epoch, 1).unwrap();
    validation::page_with_limit(&page, &filter, None, &epoch, 256).unwrap();
    assert!(validation::page_with_limit(&page, &filter, None, &epoch, 0).is_err());
    assert!(validation::page_with_limit(&page, &filter, None, &epoch, 257).is_err());
}
