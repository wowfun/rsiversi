use rsi_api_protocol::*;
use rsi_configuration_api::leaf::{
    Application, ChangeResult, Client, Operation, Outcome, SetGrant,
};
use std::sync::{Arc, Mutex};
#[derive(Debug)]
struct Remote {
    description: ConnectionDescription,
    operations: Vec<OperationSpec>,
    reply: Mutex<Option<Value>>,
}
#[async_trait::async_trait]
impl ApiClient for Remote {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> rsi_api_protocol::Result<rsi_api_protocol::OperationCatalog> {
        rsi_api_protocol::OperationCatalog::new(self.operations.clone())
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        ByteBudget::default()
    }
    async fn call(&self, op: &OperationSpec, _: RetainedBytes) -> Result<ApiOutput> {
        let value = self.reply.lock().unwrap().take().unwrap();
        Ok(ApiOutput::Reply(ApiMessage {
            json: ByteBudget::default().encode(&value, op.maximum_response_bytes)?,
            binary: None,
        }))
    }
}
use rsi_api_protocol::HostEpoch;
use rsi_configuration_api::leaf::{
    Catalog, CatalogRequest, Change, ChangeKind, Commit, Grant, Grants, Leaf, Preview, Principal,
    Target, validate_configuration,
};
use serde_json::{Value, json};

fn target() -> Target {
    Target {
        root: "a".repeat(64),
        profile: "editable".into(),
        leaf: "fixture.plugin".into(),
    }
}

#[test]
fn agent_identity_cannot_be_persisted_as_a_grant() {
    let grant = Grant {
        principal: Principal::Agent(rsi_agent_session_protocol::SessionId::new("caller").unwrap()),
        scope: rsi_configuration_api::leaf::GrantScope::Profile {
            target: target(),
            operation: ChangeKind::Disable,
        },
    };
    assert!(grant.validate().is_err());
    assert!(
        SetGrant {
            expected: "0".into(),
            scope: grant.clone(),
            granted: true
        }
        .validate()
        .is_err()
    );
    assert!(
        Grants {
            revision: "1".into(),
            scopes: vec![grant]
        }
        .validate()
        .is_err()
    );
}

#[test]
fn grant_byte_bound_is_independent_of_the_scope_count() {
    let scopes = (0..128)
        .map(|i| Grant {
            principal: Principal::Local,
            scope: rsi_configuration_api::leaf::GrantScope::Profile {
                target: Target {
                    profile: "p".repeat(255),
                    leaf: format!("{i:03}{}", "x".repeat(253)),
                    ..target()
                },
                operation: ChangeKind::Disable,
            },
        })
        .collect();
    let grants = Grants {
        revision: "1".into(),
        scopes,
    };
    assert_eq!(grants.scopes.len(), 128);
    assert!(serde_json::to_vec(&grants).unwrap().len() > 64 * 1024);
    assert!(grants.validate().is_err());
}

#[tokio::test]
async fn decoded_mutation_metadata_cannot_claim_another_review_or_known_failure() {
    let epoch = HostEpoch::generate().unwrap();
    let remote = Arc::new(Remote {
        description: ConnectionDescription {
            wire_version: rsi_api_protocol::API_WIRE_VERSION,
            endpoint_id: EndpointId::generate().unwrap(),
            host_epoch: epoch.clone(),
        },
        operations: [
            Operation::Catalog,
            Operation::Preview,
            Operation::Commit,
            Operation::Grants,
            Operation::SetGrant,
        ]
        .into_iter()
        .map(Operation::spec)
        .collect(),
        reply: Mutex::new(None),
    });
    let client = Client::new(remote.clone());
    let preview = Preview {
        host_epoch: epoch,
        target: target(),
        operation: ChangeKind::Disable,
        digest: "c".repeat(64),
        previous_version: "e".repeat(64),
        source_digest: "d".repeat(64),
        plugin: "fixture.plugin".into(),
        previous_enabled: true,
        enabled: false,
        effective_enabled: false,
    };
    for invalid in [false, true] {
        let mut other = preview.clone();
        if invalid {
            other.effective_enabled = true;
        } else {
            other.previous_enabled = false;
        }
        *remote.reply.lock().unwrap() = Some(
            serde_json::to_value(ChangeResult {
                preview: other,
                outcome: Outcome::Saved {
                    version: Some("b".repeat(64)),
                    directory_synced: true,
                    application: Application::Applied,
                },
            })
            .unwrap(),
        );
        assert!(matches!(
            client
                .commit(
                    &preview,
                    rsi_configuration_api::leaf::PreviewRequest {
                        target: preview.target.clone(),
                        change: Change::Enabled { enabled: false }
                    }
                )
                .await,
            Err(ApiError::OutcomeUnknown)
        ));
    }
    *remote.reply.lock().unwrap() = Some(json!({"revision":"01","scopes":[]}));
    assert!(matches!(
        client
            .set_grant(SetGrant {
                expected: "0".into(),
                scope: Grant {
                    principal: Principal::Local,
                    scope: rsi_configuration_api::leaf::GrantScope::Profile {
                        target: target(),
                        operation: ChangeKind::Disable
                    },
                },
                granted: true
            })
            .await,
        Err(ApiError::OutcomeUnknown)
    ));
}
#[test]
fn exact_configuration_and_closed_source_identity_are_bounded_before_use() {
    let exact: Value =
        serde_json::from_str(r#"{"number":1e+400,"integer":18446744073709551615,"null":null}"#)
            .unwrap();
    validate_configuration(&exact).unwrap();
    let change = Change::Configuration {
        value: exact.clone(),
    };
    let decoded: Change = serde_json::from_value(serde_json::to_value(&change).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap()["value"], exact);
    assert!(
        !format!(
            "{:?}",
            Change::Configuration {
                value: json!({"secret":"do-not-print"})
            }
        )
        .contains("do-not-print")
    );
    for value in [
        json!("a".repeat(64 * 1024)),
        json!("\0".repeat(12 * 1024)),
        json!(vec![0; 4096]),
    ] {
        assert!(validate_configuration(&value).is_err());
    }
    let mut nested = Value::Null;
    for _ in 0..33 {
        nested = json!([nested]);
    }
    assert!(validate_configuration(&nested).is_err());
    for profile in ["standard", "../editable", "Editable", "a b"] {
        assert!(
            Target {
                profile: profile.into(),
                ..target()
            }
            .validate()
            .is_err()
        );
    }
    for root in ["a".repeat(63), "A".repeat(64)] {
        assert!(Target { root, ..target() }.validate().is_err());
    }
    assert!(serde_json::from_value::<Target>(json!({"root":"a".repeat(64),"profile":"editable","leaf":"fixture.plugin","path":"secret"})).is_err());
}
#[test]
fn a_full_page_of_escaped_leaf_identifiers_fits_the_catalog_reply() {
    let epoch = HostEpoch::generate().unwrap();
    let profile = "p".repeat(255);
    let page = Catalog {
        host_epoch: epoch.clone(),
        principal: Principal::Local,
        root: Some(target().root),
        selected: Some(profile.clone()),
        profiles: vec![],
        leaves: (0..64)
            .map(|n| Leaf {
                target: Target {
                    profile: profile.clone(),
                    leaf: format!("{n:02}{}", "\\".repeat(254)),
                    ..target()
                },
                plugin: "\"".repeat(256),
                enabled: false,
                effective_enabled: false,
                allowed: vec![
                    ChangeKind::Enable,
                    ChangeKind::Disable,
                    ChangeKind::Configuration,
                ],
            })
            .collect(),
        next: None,
    };
    page.validate(
        &CatalogRequest {
            profile: Some(profile),
            after: None,
        },
        &epoch,
    )
    .unwrap();
    let bytes = serde_json::to_vec(&page).unwrap().len();
    assert!(bytes > 64 * 1024);
    assert!(bytes <= Operation::Catalog.spec().maximum_response_bytes);
}

#[test]
fn prepared_preview_checks_identity_before_commit() {
    let epoch = HostEpoch::generate().unwrap();
    let mut preview = Preview {
        host_epoch: epoch.clone(),
        target: target(),
        operation: ChangeKind::Disable,
        digest: "c".repeat(64),
        previous_version: "e".repeat(64),
        source_digest: "d".repeat(64),
        plugin: "fixture.plugin".into(),
        previous_enabled: true,
        enabled: false,
        effective_enabled: false,
    };
    preview.validate(&epoch).unwrap();
    preview.previous_version.pop();
    assert!(preview.validate(&epoch).is_err());
    preview.previous_version.push('e');
    for version in [None, Some("f".repeat(64)), Some(String::new())] {
        let invalid = version.as_deref() == Some("");
        let receipt = ChangeResult {
            preview: preview.clone(),
            outcome: Outcome::Saved {
                version,
                directory_synced: true,
                application: Application::Pending,
            },
        };
        assert_eq!(receipt.validate(&epoch).is_err(), invalid);
    }
    preview.enabled = true;
    assert!(preview.validate(&epoch).is_err());
    preview.enabled = false;
    preview.effective_enabled = true;
    assert!(preview.validate(&epoch).is_err());
    assert!(
        Commit {
            host_epoch: HostEpoch::generate().unwrap(),
            target: target(),
            change: Change::Enabled { enabled: false },
            digest: "c".repeat(64)
        }
        .validate(&epoch)
        .is_err()
    );
}

#[test]
fn profiles_and_leaves_require_ordered_progress_from_the_requested_cursor() {
    let epoch = HostEpoch::generate().unwrap();
    let leaf = Leaf {
        target: target(),
        plugin: "fixture.plugin".into(),
        enabled: true,
        effective_enabled: true,
        allowed: vec![ChangeKind::Disable],
    };
    let mut page = Catalog {
        host_epoch: epoch.clone(),
        principal: Principal::Local,
        root: Some(target().root),
        selected: Some("editable".into()),
        profiles: vec![],
        leaves: vec![leaf.clone()],
        next: Some(leaf.target.leaf.clone()),
    };
    let query = CatalogRequest {
        profile: Some("editable".into()),
        after: None,
    };
    page.validate(&query, &epoch).unwrap();
    let mut continuation = CatalogRequest {
        after: page.next.clone(),
        ..query.clone()
    };
    assert!(page.validate(&continuation, &epoch).is_err());
    continuation.after = Some("earlier".into());
    page.validate(&continuation, &epoch).unwrap();
    let profiles = Catalog {
        profiles: vec!["alpha".into(), "beta".into()],
        leaves: vec![],
        next: Some("beta".into()),
        ..page.clone()
    };
    profiles
        .validate(&CatalogRequest::default(), &epoch)
        .unwrap();
    let repeated = CatalogRequest {
        after: Some("alpha".into()),
        ..CatalogRequest::default()
    };
    assert!(profiles.validate(&repeated, &epoch).is_err());
    assert!(
        Catalog {
            profiles: vec![],
            ..profiles
        }
        .validate(&CatalogRequest::default(), &epoch)
        .is_err()
    );
    page.leaves.push(leaf);
    assert!(page.validate(&query, &epoch).is_err());
    page.leaves.truncate(1);
    page.next = Some("different".into());
    assert!(page.validate(&query, &epoch).is_err());
}

#[test]
fn grants_reject_noncanonical_revisions_and_duplicate_scopes() {
    let grant = Grant {
        principal: Principal::Local,
        scope: rsi_configuration_api::leaf::GrantScope::Profile {
            target: target(),
            operation: ChangeKind::Disable,
        },
    };
    assert!(
        Grants {
            revision: "01".into(),
            scopes: vec![]
        }
        .validate()
        .is_err()
    );
    assert!(
        Grants {
            revision: "1".into(),
            scopes: vec![grant.clone(), grant]
        }
        .validate()
        .is_err()
    );
}

#[test]
fn largest_escaped_configuration_fits_the_actual_leaf_request_envelope() {
    let value = serde_json::json!("\\".repeat(32767));
    validate_configuration(&value).unwrap();
    assert_eq!(serde_json::to_vec(&value).unwrap().len(), 65536);
    let request = rsi_configuration_api::leaf::PreviewRequest {
        target: target(),
        change: Change::Configuration { value },
    };
    ByteBudget::default()
        .encode(&request, Operation::Preview.spec().maximum_request_bytes)
        .expect("the leaf API embeds a value, not its JSON string");
}

#[test]
fn ssh_grants_bind_exact_machine_operation_server_and_credential_addresses() {
    use rsi_configuration_api::leaf::GrantScope;
    use rsi_credentials_protocol::CredentialRef;
    use rsi_execution_protocol::ExecutionTargetId;
    let machine = ExecutionTargetId::parse("a".repeat(32)).unwrap();
    let credential = CredentialRef::new("rsi.mcp", "selected").unwrap();
    let use_scope = GrantScope::SshUse {
        target: machine.clone(),
    };
    let manage = GrantScope::SshManage {
        target: machine.clone(),
    };
    let stdio = GrantScope::SshStdio {
        target: machine.clone(),
        server: "exact-server".into(),
        credentials: vec![credential.clone()],
    };
    for scope in [&use_scope, &manage, &stdio] {
        scope.validate().unwrap();
    }
    assert_eq!(
        [
            use_scope.clone(),
            manage,
            stdio.clone(),
            GrantScope::SshUse {
                target: ExecutionTargetId::parse("b".repeat(32)).unwrap()
            }
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len(),
        4
    );
    for credentials in [
        vec![credential.clone(), credential],
        vec![CredentialRef::new("rsi.ai", "model-secret").unwrap()],
        (0..33)
            .map(|index| CredentialRef::new("rsi.mcp", format!("{index:02}")).unwrap())
            .collect(),
    ] {
        assert!(
            GrantScope::SshStdio {
                target: machine.clone(),
                server: "exact-server".into(),
                credentials
            }
            .validate()
            .is_err()
        );
    }
    for server in [String::new(), "../server".into(), "a".repeat(65)] {
        assert!(
            GrantScope::SshStdio {
                target: machine.clone(),
                server,
                credentials: vec![]
            }
            .validate()
            .is_err()
        );
    }
    assert!(
        serde_json::from_value::<GrantScope>(
            json!({"kind":"ssh_use","target":machine,"credentials":[]})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<Grant>(
            json!({"principal":{"kind":"local"},"target":target(),"operation":"disable"})
        )
        .is_err()
    );
    let encoded = serde_json::to_value(Grant {
        principal: Principal::Local,
        scope: stdio.clone(),
    })
    .unwrap();
    assert_eq!(
        serde_json::from_value::<Grant>(encoded).unwrap().scope,
        stdio
    );
}
