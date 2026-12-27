use super::*;
use serde_json::json;

#[test]
fn query_byte_and_continuation_bounds_reject_before_source_work() {
    let request = |query: String| Request::Query {
        scope: QueryScope::AccessibleHost,
        query,
        after: None,
    };
    assert!(request("界".repeat(85)).validate().is_ok());
    assert!(request("界".repeat(86)).validate().is_err());
    assert!(request("a".repeat(256)).validate().is_ok());
    for query in ["a".repeat(257), " ".into(), "a\nb".into()] {
        assert!(request(query).validate().is_err());
    }
    assert!(
        Request::Discover {
            scope: QueryScope::AccessibleHost,
            after: Some("a".repeat(32))
        }
        .validate()
        .is_ok()
    );
    for after in ["a".repeat(31), "A".repeat(32), "a".repeat(33)] {
        assert!(
            Request::Discover {
                scope: QueryScope::AccessibleHost,
                after: Some(after)
            }
            .validate()
            .is_err()
        );
    }
}

fn fixture() -> (Request, Hit, Coverage) {
    let scope = serde_json::from_value(
        json!({"workspace":"b".repeat(64),"conversation":{"kind":"external","id":"history"}}),
    )
    .unwrap();
    let hit: Hit = serde_json::from_value(json!({"source":{"kind":"observed","owner":"acp","id":"history","epoch":"1"},"original":{"record":{"sequence":"1","kind":"human","content_index":0},"through_seq":"2","start":0,"end":4,"text_sha256":"a".repeat(64),"scanned_bytes":128},"preview":"text"})).unwrap();
    let coverage = Coverage {
        source: hit.source.clone(),
        indexed_through: 2,
        observed_through: 2,
        omissions: 0,
        has_more: false,
    };
    (
        Request::Query {
            scope: QueryScope::Conversation { source: scope },
            query: "text".into(),
            after: None,
        },
        hit,
        coverage,
    )
}

fn candidate(request: &Request, hit: Hit) -> Match {
    Match {
        label: "saved".into(),
        scope: request.scope().unwrap().clone(),
        hit,
        reference_allowed: true,
        highlights: vec![],
    }
}

fn page(matches: Vec<Match>, next: Option<QueryCursor>) -> Reply {
    Reply::Matches {
        progress: QueryProgress {
            visible_sources: 1,
            ..Default::default()
        },
        matches,
        next,
    }
}

#[test]
fn replies_reject_match_count_and_encoded_byte_overflow() {
    let (request, hit, _) = fixture();
    let mut matches = (1..=65)
        .map(|sequence| {
            let mut hit = hit.clone();
            hit.original.record.sequence = sequence;
            hit.original.through_seq = 65;
            candidate(&request, hit)
        })
        .collect::<Vec<_>>();
    assert!(validate_reply(&request, &page(matches.clone(), None)).is_err());
    matches.pop();
    validate_reply(&request, &page(matches.clone(), None)).unwrap();
    for row in &mut matches {
        row.hit.original.end = 2048;
        row.hit.original.scanned_bytes = 4096;
        row.hit.preview = "\u{0001}".repeat(2048);
        row.hit.validate().unwrap();
    }
    let reply = page(matches, None);
    assert!(serde_json::to_vec(&reply).unwrap().len() > 256 * 1024);
    assert!(validate_reply(&request, &reply).is_err());
}

#[test]
fn history_client_rejects_uncorrelated_duplicate_candidates_and_incomplete_coverage() {
    let (request, hit, mut coverage) = fixture();
    let mut row = candidate(&request, hit);
    assert!(validate_reply(&request, &page(vec![row.clone(), row.clone()], None)).is_err());
    row.hit.source = ReferenceSource::Observed {
        owner: "acp".into(),
        id: "foreign".into(),
        epoch: 1,
    };
    assert!(validate_reply(&request, &page(vec![row], None)).is_err());
    coverage.observed_through = 3;
    assert!(
        coverage.validate().is_err(),
        "unindexed tail cannot claim full coverage"
    );
    coverage.has_more = true;
    coverage.validate().unwrap();
}

#[test]
fn coverage_wire_decodes_canonical_decimal_strings_once() {
    let (_, _, mut coverage) = fixture();
    coverage.observed_through = u64::MAX;
    coverage.omissions = 9_007_199_254_740_993;
    coverage.has_more = true;
    let wire = serde_json::to_value(&coverage).unwrap();
    assert_eq!(wire["indexed_through"], "2");
    assert_eq!(wire["observed_through"], "18446744073709551615");
    assert_eq!(wire["omissions"], "9007199254740993");
    assert_eq!(
        serde_json::from_value::<Coverage>(wire.clone()).unwrap(),
        coverage
    );
    for (key, bad) in [
        ("indexed_through", json!(2)),
        ("indexed_through", json!("02")),
        ("observed_through", json!("+3")),
        ("omissions", json!("18446744073709551616")),
    ] {
        let mut malformed = wire.clone();
        malformed[key] = bad;
        assert!(serde_json::from_value::<Coverage>(malformed).is_err());
    }
}

#[test]
fn streamed_labels_are_bound_to_native_matches_in_the_same_frame() {
    let (request, hit, _) = fixture();
    let mut item = candidate(&request, hit);
    let session = SessionId::new("history").unwrap();
    let mut labels = BTreeMap::from([(
        session.clone(),
        SessionLabel {
            title: Some("title".into()),
            archived: true,
        },
    )]);
    assert!(
        validate_labels(std::slice::from_ref(&item), &labels).is_err(),
        "external IDs may collide"
    );
    item.scope.conversation = ConversationIdentity::Native(session.clone());
    validate_labels(std::slice::from_ref(&item), &labels).unwrap();
    labels.get_mut(&session).unwrap().title = Some("界".repeat(86));
    assert!(validate_labels(&[item], &labels).is_err());
}

#[test]
fn history_highlights_use_utf16_without_splitting_surrogate_pairs() {
    let (request, mut hit, _) = fixture();
    hit.preview = "🔥".into();
    let mut row = candidate(&request, hit);
    row.highlights = vec![Highlight { start: 0, end: 2 }];
    validate_reply(&request, &page(vec![row.clone()], None)).unwrap();
    row.highlights[0].end = 1;
    assert!(validate_reply(&request, &page(vec![row], None)).is_err());
}

#[test]
fn history_client_rejects_backward_original_windows_and_repeated_cursors() {
    let (request, hit, _) = fixture();
    let read = Request::Read {
        scope: request.scope().unwrap().clone(),
        hit: hit.clone(),
        offset: 4,
    };
    let backward = Reply::Original {
        hit: hit.clone(),
        offset: 4,
        next_offset: 0,
        has_more: true,
        text: String::new(),
    };
    assert!(validate_reply(&read, &backward).is_err());
    let scope = QueryScope::Conversation {
        source: request.scope().unwrap().clone(),
    };
    let cursor = QueryCursor {
        generation: "a".repeat(32),
        revision: "1".into(),
        scope: scope.clone(),
        query: "text".into(),
        caller: "b".repeat(64),
        visibility: "c".repeat(64),
        after: "7".into(),
    };
    let mut search = SearchRequest {
        scope,
        query: "text".into(),
        after: Some(cursor.clone()),
        continuation: Some("a".repeat(32)),
    };
    assert!(search.clone().into_query().is_err());
    search.continuation = None;
    let reply = page(vec![candidate(&request, hit)], Some(cursor));
    assert!(validate_reply(&search.into_query().unwrap(), &reply).is_err());
}

#[test]
fn range_reply_checks_source_membership_and_opaque_progress_without_raw_scan_counts() {
    let (exact, hit, coverage) = fixture();
    let scope = exact.scope().unwrap().clone();
    let request = Request::Query {
        scope: QueryScope::Workspace {
            workspace: scope.workspace.clone(),
        },
        query: "text".into(),
        after: None,
    };
    let mut reply = Reply::Matches {
        progress: QueryProgress {
            visible_sources: 1,
            ..Default::default()
        },
        matches: vec![Match {
            label: "saved project".into(),
            scope,
            hit,
            highlights: vec![],
            reference_allowed: true,
        }],
        next: None,
    };
    validate_reply(&request, &reply).unwrap();
    if let Reply::Matches { matches, .. } = &mut reply {
        matches[0].scope.workspace = serde_json::from_value(json!("c".repeat(64))).unwrap();
    }
    assert!(validate_reply(&request, &reply).is_err());
    let progress = Request::Progress {
        scope: QueryScope::AccessibleHost,
        after: None,
    };
    let source = SourceCoverage {
        label: "saved project".into(),
        unavailable: false,
        scope: exact.scope().unwrap().clone(),
        coverage,
        reference_allowed: true,
    };
    let reply = Reply::Progress {
        progress: QueryProgress {
            continuation: Some("a".repeat(32)),
            ..Default::default()
        },
        sources: vec![source],
        next: None,
    };
    validate_reply(&progress, &reply).unwrap();
    let encoded = serde_json::to_value(&reply).unwrap();
    assert!(encoded["progress"].get("sources").is_none());
    assert!(encoded["progress"].get("native_after").is_none());
}

#[test]
fn partial_metadata_failure_cannot_claim_complete_discovery() {
    let request = Request::Progress {
        scope: QueryScope::AccessibleHost,
        after: None,
    };
    let mut reply = Reply::Progress {
        progress: QueryProgress {
            metadata_unavailable: true,
            ..Default::default()
        },
        sources: vec![],
        next: None,
    };
    validate_reply(&request, &reply).unwrap();
    if let Reply::Progress { progress, .. } = &mut reply {
        progress.discovery_complete = true;
    }
    assert!(validate_reply(&request, &reply).is_err());
}

#[test]
fn discover_query_validates_bounds_and_matches_reply() {
    let valid = Request::DiscoverQuery {
        scope: QueryScope::AccessibleHost,
        query: "needle".into(),
        after: Some("a".repeat(32)),
    };
    valid.validate().unwrap();
    assert_eq!(valid.name(), "discover_query");
    assert_eq!(valid.spec().effect, OperationEffect::Mutation);

    assert!(
        Request::DiscoverQuery {
            scope: QueryScope::AccessibleHost,
            query: " ".into(),
            after: None,
        }
        .validate()
        .is_err()
    );
    assert!(
        Request::DiscoverQuery {
            scope: QueryScope::AccessibleHost,
            query: "needle".into(),
            after: Some("bad".into()),
        }
        .validate()
        .is_err()
    );

    let (search, hit, _) = fixture();
    let scope = search.scope().unwrap().clone();
    let reply = Reply::Matches {
        progress: QueryProgress {
            discovery_complete: true,
            visible_sources: 1,
            pending_sources: 0,
            ..Default::default()
        },
        matches: vec![Match {
            label: "Local:/workspace".into(),
            scope,
            hit,
            highlights: vec![],
            reference_allowed: true,
        }],
        next: None,
    };
    validate_reply(&valid, &reply).unwrap();
    assert!(
        validate_reply(
            &valid,
            &Reply::Progress {
                progress: QueryProgress::default(),
                sources: vec![],
                next: None,
            }
        )
        .is_err()
    );
}
