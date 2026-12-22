use super::{HostProfileId, ProfileCatalog, RunningRsi, composition, fixture, host_profile};
use rsi_api_protocol::{ApiError, ApiOutput, ByteBudget, CallOrigin, OperationSpec};
use rsi_configuration_api::leaf::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex};
#[path = "profile_leaf_tool.rs"]
mod tool;

async fn raw(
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
        panic!("finite source operation")
    };
    Ok(serde_json::from_slice(reply.json.as_bytes()).unwrap())
}
async fn call<T: DeserializeOwned>(
    running: &RunningRsi,
    origin: CallOrigin,
    op: Operation,
    input: &impl Serialize,
) -> Reply<T> {
    match raw(running, origin, op.spec(), input).await {
        Ok(value) => Ok(Ok(serde_json::from_value(value).unwrap())),
        Err(ApiError::Domain(bytes)) => Ok(Err(serde_json::from_slice(bytes.as_bytes()).unwrap())),
        Err(error) => Err(error),
    }
}
async fn catalog(running: &RunningRsi, origin: CallOrigin, profile: &str) -> Catalog {
    call(
        running,
        origin,
        Operation::Catalog,
        &CatalogRequest {
            profile: Some(profile.into()),
            after: None,
        },
    )
    .await
    .unwrap()
    .unwrap()
}
async fn grant(running: &RunningRsi, scope: Grant, granted: bool) {
    let grants: Grants = call(running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    let changed: Grants = call(
        running,
        CallOrigin::Local,
        Operation::SetGrant,
        &SetGrant {
            expected: grants.revision.clone(),
            scope: scope.clone(),
            granted,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        changed.revision.parse::<u64>().unwrap(),
        grants.revision.parse::<u64>().unwrap() + 1
    );
    assert_eq!(changed.scopes.contains(&scope), granted);
}
fn commit(preview: &Preview) -> Commit {
    assert_ne!(preview.operation, ChangeKind::Configuration);
    Commit {
        host_epoch: preview.host_epoch.clone(),
        target: preview.target.clone(),
        change: Change::Enabled {
            enabled: preview.enabled,
        },
        digest: preview.digest.clone(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn earlier_grant_storage_is_rejected_without_rewriting_it() {
    for version in [3, 4] {
        let fixture = fixture("http://127.0.0.1:1");
        let running = RunningRsi::boot_host_profile(
            composition(fixture.paths.clone()),
            &host_profile(&fixture),
        )
        .await
        .unwrap();
        let target = catalog(&running, CallOrigin::Local, "fixture")
            .await
            .leaves
            .into_iter()
            .find(|leaf| leaf.target.leaf == "fixture-provider")
            .unwrap()
            .target;
        grant(
            &running,
            Grant {
                principal: Principal::Local,
                scope: rsi_configuration_api::leaf::GrantScope::Profile {
                    target,
                    operation: ChangeKind::Disable,
                },
            },
            true,
        )
        .await;
        assert!(running.shutdown().await.is_clean());
        let path = fixture.base_document("rsi.profile-leaves");
        let mut envelope: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        envelope["units"]["rsi.profile-leaves"]["version"] = serde_json::json!(version);
        if version == 4 {
            envelope["units"]["rsi.profile-leaves"]["records"] = serde_json::json!("invalid");
        }
        let original = serde_json::to_vec(&envelope).unwrap();
        std::fs::write(&path, &original).unwrap();
        let result = RunningRsi::boot_host_profile(
            composition(fixture.paths.clone()),
            &host_profile(&fixture),
        )
        .await;
        let Err(error) = result else {
            panic!("old grant storage must not activate")
        };
        if version == 3 {
            assert!(
                error.to_string().contains("grant storage version 4"),
                "{error}"
            );
            assert!(error.to_string().contains("explicit reset"), "{error}");
        } else {
            assert!(!error.to_string().contains("explicit reset"), "{error}");
            assert!(
                !error.to_string().contains("grant storage version 4"),
                "{error}"
            );
        }
        assert!(!error.to_string().contains("timed out"), "{error}");
        let after = std::fs::read(path).unwrap();
        assert_eq!(after, original);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exhausted_grant_revision_rejects_revocation_without_closing_its_scope() {
    let fixture = fixture("http://127.0.0.1:1");
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let page = catalog(&running, CallOrigin::Local, "fixture").await;
    let target = page
        .leaves
        .iter()
        .find(|leaf| leaf.target.leaf == "fixture-provider")
        .unwrap()
        .target
        .clone();
    let scope = Grant {
        principal: Principal::Local,
        scope: rsi_configuration_api::leaf::GrantScope::Profile {
            target: target.clone(),
            operation: ChangeKind::Disable,
        },
    };
    grant(&running, scope.clone(), true).await;
    assert!(running.shutdown().await.is_clean());
    let path = fixture.base_document("rsi.profile-leaves");
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut grants: Grants = serde_json::from_value(
        envelope["units"]["rsi.profile-leaves"]["records"][0]["value"].take(),
    )
    .unwrap();
    grants.revision = u64::MAX.to_string();
    grants.validate().unwrap();
    envelope["units"]["rsi.profile-leaves"]["records"][0]["value"] =
        serde_json::to_value(&grants).unwrap();
    std::fs::write(path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    assert!(matches!(
        call::<Grants>(
            &running,
            CallOrigin::Local,
            Operation::SetGrant,
            &SetGrant {
                expected: grants.revision.clone(),
                scope: scope.clone(),
                granted: false
            }
        )
        .await,
        Err(ApiError::Capacity)
    ));
    let unchanged: Grants = call(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.revision, grants.revision);
    assert_eq!(unchanged.scopes, grants.scopes);
    let page = catalog(&running, CallOrigin::Local, "fixture").await;
    let leaf = page
        .leaves
        .iter()
        .find(|leaf| leaf.target == target)
        .unwrap();
    assert!(leaf.allowed.contains(&ChangeKind::Disable));
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test]
async fn grants_stay_readable_across_an_oversize_mutation_and_restart() {
    let fixture = fixture("http://127.0.0.1:1");
    let profile = host_profile(&fixture);
    let boot = || RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &profile);
    let running = boot().await.unwrap();
    let mut current = call::<Grants>(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    let mut rejected = false;
    for i in 0..Grants::MAXIMUM_SCOPES {
        let scope = Grant {
            principal: Principal::Local,
            scope: GrantScope::Profile {
                target: Target {
                    root: "a".repeat(64),
                    profile: "p".repeat(255),
                    leaf: format!("{i:03}{}", "\"".repeat(253)),
                },
                operation: ChangeKind::Enable,
            },
        };
        let change = SetGrant {
            expected: current.revision.clone(),
            scope,
            granted: true,
        };
        match call::<Grants>(&running, CallOrigin::Local, Operation::SetGrant, &change)
            .await
            .unwrap()
        {
            Ok(next) => current = next,
            Err(error) => {
                assert_eq!(error, Failure::Busy);
                assert_eq!(current.scopes.len(), i);
                let mut too_large = current.clone();
                too_large.scopes.push(change.scope);
                assert!(serde_json::to_vec(&too_large).unwrap().len() > MAXIMUM_REPLY_BYTES);
                rejected = true;
                break;
            }
        }
    }
    assert!(rejected);
    assert!(running.shutdown().await.is_clean());
    let running = boot().await.unwrap();
    let after = call::<Grants>(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.revision, current.revision);
    assert_eq!(after.scopes, current.scopes);
    let scope = after.scopes[0].clone();
    grant(&running, scope.clone(), true).await;
    grant(&running, scope.clone(), false).await;
    grant(&running, scope, false).await;
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test]
async fn profile_pages_project_exact_open_scopes_in_operation_order() {
    use std::fmt::Write as _;
    let fixture = fixture("http://127.0.0.1:1");
    let sources = ProfileCatalog::new(
        fixture.paths.clone(),
        rsi::ApplicationCatalogMetadata::default(),
    );
    let path = sources.host_path(&HostProfileId::new("bulk").unwrap());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut document = String::from("format = 1\n");
    for i in (0..130).rev() {
        writeln!(document, "[[steps]]\nkind = 'plugin'\nid = 'zz-page-{i:03}'\nplugin = 'rsi.ai.provider.openai-compatible'\nenabled = false").unwrap();
    }
    std::fs::write(path, document).unwrap();
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    // Start beyond the linked Host fragments.
    let page = |after| async {
        let query = CatalogRequest {
            profile: Some("bulk".into()),
            after,
        };
        call::<Catalog>(&running, CallOrigin::Local, Operation::Catalog, &query)
            .await
            .unwrap()
            .unwrap()
    };
    let first = page(Some("zz-page-".into())).await;
    assert_eq!(first.leaves.len(), 64);
    assert_eq!(first.next.as_deref(), Some("zz-page-063"));
    let target = Target {
        leaf: "zz-page-064".into(),
        ..first.leaves[0].target.clone()
    };
    let scope = |target, operation| Grant {
        principal: Principal::Local,
        scope: GrantScope::Profile { target, operation },
    };
    grant(
        &running,
        scope(target.clone(), ChangeKind::Configuration),
        true,
    )
    .await;
    grant(&running, scope(target.clone(), ChangeKind::Enable), true).await;
    grant(
        &running,
        scope(
            Target {
                profile: "another".into(),
                ..target.clone()
            },
            ChangeKind::Disable,
        ),
        true,
    )
    .await;
    let second = page(first.next.clone()).await;
    assert_eq!(second.next.as_deref(), Some("zz-page-127"));
    assert_eq!(second.leaves[0].target, target);
    assert_eq!(
        second.leaves[0].allowed,
        [ChangeKind::Enable, ChangeKind::Configuration]
    );
    assert!(
        second.leaves[1..]
            .iter()
            .all(|leaf| leaf.allowed.is_empty())
    );
    grant(&running, scope(target, ChangeKind::Enable), false).await;
    let updated = page(first.next).await;
    assert_eq!(updated.leaves[0].allowed, [ChangeKind::Configuration]);
    let last = page(second.next).await;
    assert_eq!(last.next, None);
    let rows = first
        .leaves
        .into_iter()
        .chain(second.leaves)
        .chain(last.leaves);
    assert!(
        rows.map(|leaf| leaf.target.leaf)
            .eq((0..130).map(|i| format!("zz-page-{i:03}")))
    );
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "One public owner lifecycle preserves the causal grant, source, and receipt sequence"
)]
async fn profile_leaf_owner_revalidates_grants_and_review_before_publication() {
    let fixture = fixture("http://127.0.0.1:1");
    let source = std::fs::read(&fixture.profile).unwrap();
    let sources = ProfileCatalog::new(
        fixture.paths.clone(),
        rsi::ApplicationCatalogMetadata::default(),
    );
    let editable = sources
        .copy_host(
            &HostProfileId::new("fixture").unwrap(),
            &HostProfileId::new("editable").unwrap(),
        )
        .unwrap();
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let page = catalog(&running, CallOrigin::Local, "editable").await;
    assert_eq!(page.selected.as_deref(), Some("fixture"));
    let leaf = page
        .leaves
        .iter()
        .find(|leaf| leaf.target.leaf == "fixture-provider")
        .unwrap();
    assert!(leaf.allowed.is_empty());
    let public = serde_json::to_string(&page).unwrap();
    for secret in [
        "fixture-secret",
        "http://127.0.0.1:1",
        "context_window_tokens",
    ] {
        assert!(!public.contains(secret));
    }
    let request = PreviewRequest {
        target: leaf.target.clone(),
        change: Change::Enabled { enabled: false },
    };
    let denied: Reply<Preview> =
        call(&running, CallOrigin::Local, Operation::Preview, &request).await;
    assert_eq!(denied.unwrap().unwrap_err(), Failure::Unauthorized);
    let scope = Grant {
        principal: Principal::Local,
        scope: rsi_configuration_api::leaf::GrantScope::Profile {
            target: leaf.target.clone(),
            operation: ChangeKind::Disable,
        },
    };
    grant(&running, scope.clone(), true).await;
    let preview: Preview = call(&running, CallOrigin::Local, Operation::Preview, &request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&editable).unwrap(), source);
    assert!(!preview.enabled);
    std::fs::write(
        &editable,
        [source.as_slice(), b"\n# another writer\n"].concat(),
    )
    .unwrap();
    assert_eq!(
        call::<ChangeResult>(
            &running,
            CallOrigin::Local,
            Operation::Commit,
            &commit(&preview)
        )
        .await
        .unwrap()
        .unwrap_err(),
        Failure::Conflict
    );
    let preview: Preview = call(&running, CallOrigin::Local, Operation::Preview, &request)
        .await
        .unwrap()
        .unwrap();
    grant(&running, scope.clone(), false).await;
    let denied: Reply<ChangeResult> = call(
        &running,
        CallOrigin::Local,
        Operation::Commit,
        &commit(&preview),
    )
    .await;
    assert_eq!(denied.unwrap().unwrap_err(), Failure::Unauthorized);
    grant(&running, scope, true).await;
    let receipt: ChangeResult = call(
        &running,
        CallOrigin::Local,
        Operation::Commit,
        &commit(&preview),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        receipt.outcome,
        Outcome::Saved {
            application: Application::NotSelected,
            ..
        }
    ));
    let bytes = std::fs::read(&editable).unwrap();
    assert_eq!(
        call::<ChangeResult>(
            &running,
            CallOrigin::Local,
            Operation::Commit,
            &commit(&preview)
        )
        .await
        .unwrap()
        .unwrap_err(),
        Failure::Conflict
    );
    assert_eq!(
        std::fs::read(&editable).unwrap(),
        bytes,
        "stale review cannot append another override"
    );
    let enable = Grant {
        principal: Principal::Local,
        scope: GrantScope::Profile {
            target: request.target.clone(),
            operation: ChangeKind::Enable,
        },
    };
    grant(&running, enable.clone(), true).await;
    let Outcome::Saved {
        version: Some(initial),
        ..
    } = receipt.outcome
    else {
        panic!("the source owner must return a version after a successful replacement");
    };
    let mut version = initial.clone();
    let mut original_inverse = None;
    for index in 0..260 {
        let request = PreviewRequest {
            target: request.target.clone(),
            change: Change::Enabled {
                enabled: index % 2 == 0,
            },
        };
        let preview: Preview = call(&running, CallOrigin::Local, Operation::Preview, &request)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preview.previous_version, version);
        if index == 0 {
            original_inverse = Some(commit(&preview));
        } else if index == 2 {
            assert_eq!(std::fs::read(&editable).unwrap(), bytes);
            assert_ne!(preview.previous_version, initial);
            assert_eq!(
                call::<ChangeResult>(
                    &running,
                    CallOrigin::Local,
                    Operation::Commit,
                    original_inverse.as_ref().unwrap()
                )
                .await
                .unwrap()
                .unwrap_err(),
                Failure::Conflict
            );
        }
        let result: ChangeResult = call(
            &running,
            CallOrigin::Local,
            Operation::Commit,
            &commit(&preview),
        )
        .await
        .unwrap()
        .unwrap();
        let Outcome::Saved {
            version: Some(next),
            ..
        } = result.outcome
        else {
            panic!("change {index}: {result:?}");
        };
        version = next;
    }
    assert_eq!(std::fs::read(&editable).unwrap(), bytes);
    grant(&running, enable, false).await;
    assert_eq!(std::fs::read(&fixture.profile).unwrap(), source);
    assert!(running.shutdown().await.is_clean());
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let current = catalog(&running, CallOrigin::Local, "editable").await;
    let leaf = current
        .leaves
        .iter()
        .find(|leaf| leaf.target.leaf == "fixture-provider")
        .unwrap();
    assert!(!leaf.enabled);
    assert_eq!(leaf.allowed, vec![ChangeKind::Disable]);
    assert!(matches!(
        call::<ChangeResult>(
            &running,
            CallOrigin::Local,
            Operation::Commit,
            &commit(&preview)
        )
        .await,
        Err(ApiError::Unavailable)
    ));
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "One public owner lifecycle preserves the causal grant, source, and receipt sequence"
)]
async fn profile_leaf_device_needs_both_grants_without_retained_proposals() {
    let fixture = fixture("http://127.0.0.1:1");
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let device = running
        .device_administration()
        .unwrap()
        .register("leaf-device")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    assert!(matches!(
        call::<Catalog>(
            &running,
            origin.clone(),
            Operation::Catalog,
            &CatalogRequest::default()
        )
        .await,
        Err(ApiError::Unauthorized)
    ));
    raw(
        &running,
        CallOrigin::Local,
        rsi_configuration_api::ConfigurationOperation::SetGrant.spec(),
        &json!({"device":device.record.id,"expected_revision":"0","granted":true}),
    )
    .await
    .unwrap();
    let page = catalog(&running, origin.clone(), "fixture").await;
    let target = page
        .leaves
        .iter()
        .find(|leaf| leaf.target.leaf == "fixture-provider")
        .unwrap()
        .target
        .clone();
    let request = PreviewRequest {
        target: target.clone(),
        change: Change::Enabled { enabled: false },
    };
    assert_eq!(
        call::<Preview>(&running, origin.clone(), Operation::Preview, &request)
            .await
            .unwrap()
            .unwrap_err(),
        Failure::Unauthorized
    );
    grant(
        &running,
        Grant {
            principal: Principal::Local,
            scope: rsi_configuration_api::leaf::GrantScope::Profile {
                target: target.clone(),
                operation: ChangeKind::Disable,
            },
        },
        true,
    )
    .await;
    let local: Preview = call(&running, CallOrigin::Local, Operation::Preview, &request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        call::<ChangeResult>(&running, origin.clone(), Operation::Commit, &commit(&local))
            .await
            .unwrap()
            .unwrap_err(),
        Failure::Unauthorized
    );
    let scope = Grant {
        principal: Principal::Device(device.record.id.clone()),
        scope: rsi_configuration_api::leaf::GrantScope::Profile {
            target,
            operation: ChangeKind::Disable,
        },
    };
    grant(&running, scope.clone(), true).await;
    let preview: Preview = call(&running, origin.clone(), Operation::Preview, &request)
        .await
        .unwrap()
        .unwrap();
    for _ in 0..8 {
        call::<Preview>(&running, origin.clone(), Operation::Preview, &request)
            .await
            .unwrap()
            .unwrap();
    }
    call::<Preview>(&running, CallOrigin::Local, Operation::Preview, &request)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        call::<Grants>(&running, origin.clone(), Operation::Grants, &json!({})).await,
        Err(ApiError::Unauthorized)
    ));
    grant(&running, scope, false).await;
    assert_eq!(
        call::<ChangeResult>(
            &running,
            origin.clone(),
            Operation::Commit,
            &commit(&preview)
        )
        .await
        .unwrap()
        .unwrap_err(),
        Failure::Unauthorized
    );
    assert!(running.shutdown().await.is_clean());
}

#[derive(Debug, Default)]
struct Preparation {
    entered: tokio::sync::Notify,
    released: Mutex<bool>,
    ready: Condvar,
}
impl Preparation {
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.ready.notify_all();
    }
}
struct Release(Arc<Preparation>);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.release();
    }
}
#[derive(Debug)]
struct SlowFactory(Arc<Preparation>);
#[async_trait::async_trait]
impl rsi_meta::PluginFactory for SlowFactory {
    fn prepare(
        &self,
        config: &rsi_meta::ConfigValue,
    ) -> rsi_meta::Result<rsi_meta::PreparedActivation> {
        if config["invalid"] == true {
            return Err(rsi_meta::MetaError::InvalidInput(
                "secret preparation detail".into(),
            ));
        }
        if config["pause"] == true {
            self.0.entered.notify_one();
            let mut released = self.0.released.lock().unwrap();
            while !*released {
                released = self.0.ready.wait(released).unwrap();
            }
        }
        Ok(rsi_meta::PreparedActivation::new(config.clone()))
    }
    async fn activate(&self, _: rsi_meta::ActivationPlan) -> rsi_meta::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "One public owner lifecycle preserves the causal grant, source, and receipt sequence"
)]
async fn profile_revocation_publishes_before_drain_without_blocking_unrelated_grants() {
    let fixture = fixture("http://127.0.0.1:1");
    let mut source = std::fs::read_to_string(&fixture.profile).unwrap();
    source.push_str(
        "\n[[steps]]\nkind='plugin'\nid='slow'\nplugin='fixture.slow'\nconfig={pause=false}\n",
    );
    std::fs::write(&fixture.profile, &source).unwrap();
    let evidence = Arc::new(Preparation::default());
    let _release = Release(evidence.clone());
    let mut builder = rsi::StandardAddonBuilder::new("fixture.profile-leaf");
    builder
        .register_linked(
            "fixture.slow",
            "1",
            rsi_meta::UpdateMode::Replayable,
            Arc::new(SlowFactory(evidence.clone())),
        )
        .unwrap();
    let composition = composition(fixture.paths.clone())
        .with_addons(rsi::StandardAddonSet::new([builder.build().unwrap()]).unwrap());
    let running = Arc::new(
        RunningRsi::boot_host_profile(composition, &host_profile(&fixture))
            .await
            .unwrap(),
    );
    let mut query = CatalogRequest {
        profile: Some("fixture".into()),
        after: None,
    };
    let target = loop {
        let page: Catalog = call(&running, CallOrigin::Local, Operation::Catalog, &query)
            .await
            .unwrap()
            .unwrap();
        page.validate(
            &query,
            &running.connection_description().unwrap().host_epoch,
        )
        .unwrap();
        if let Some(leaf) = page.leaves.iter().find(|leaf| leaf.target.leaf == "slow") {
            break leaf.target.clone();
        }
        query.after = Some(
            page.next
                .expect("slow leaf must occur on a bounded later page"),
        );
    };
    let scope = Grant {
        principal: Principal::Local,
        scope: rsi_configuration_api::leaf::GrantScope::Profile {
            target: target.clone(),
            operation: ChangeKind::Configuration,
        },
    };
    grant(&running, scope.clone(), true).await;
    let bad = PreviewRequest {
        target: target.clone(),
        change: Change::Configuration {
            value: json!({"invalid":true}),
        },
    };
    assert_eq!(
        call::<Preview>(&running, CallOrigin::Local, Operation::Preview, &bad)
            .await
            .unwrap()
            .unwrap_err(),
        Failure::Preparation
    );
    let read: Grants = call(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    let preview = {
        let running = running.clone();
        tokio::spawn(async move {
            call::<Preview>(
                &running,
                CallOrigin::Local,
                Operation::Preview,
                &PreviewRequest {
                    target,
                    change: Change::Configuration {
                        value: json!({"pause":true}),
                    },
                },
            )
            .await
        })
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        evidence.entered.notified(),
    )
    .await
    .unwrap();
    preview.abort();
    assert!(preview.await.unwrap_err().is_cancelled());
    let unblock = fixture.block_base_write("rsi.profile-leaves");
    let failed: Reply<Grants> = call(
        &running,
        CallOrigin::Local,
        Operation::SetGrant,
        &SetGrant {
            expected: read.revision.clone(),
            scope: scope.clone(),
            granted: false,
        },
    )
    .await;
    assert!(matches!(failed, Err(ApiError::Unavailable)));
    unblock();
    grant(&running, scope.clone(), true).await;
    // A fresh preview crosses the renewed gate and reaches preparation.
    assert_eq!(
        call::<Preview>(&running, CallOrigin::Local, Operation::Preview, &bad)
            .await
            .unwrap()
            .unwrap_err(),
        Failure::Preparation
    );
    let read: Grants = call(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    let revoke = SetGrant {
        expected: read.revision,
        scope: scope.clone(),
        granted: false,
    };
    let mut revoke = Box::pin(call::<Grants>(
        &running,
        CallOrigin::Local,
        Operation::SetGrant,
        &revoke,
    ));
    assert!(futures_util::poll!(revoke.as_mut()).is_pending());
    let during = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let grants: Grants = call(&running, CallOrigin::Local, Operation::Grants, &json!({}))
                .await
                .unwrap()
                .unwrap();
            if !grants.scopes.contains(&scope) {
                break grants;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("revocation must publish without waiting for the paused preparation");
    let mut unrelated = scope.clone();
    let rsi_configuration_api::leaf::GrantScope::Profile { operation, .. } = &mut unrelated.scope
    else {
        panic!("profile fixture")
    };
    *operation = ChangeKind::Disable;
    let changed: Grants = call(
        &running,
        CallOrigin::Local,
        Operation::SetGrant,
        &SetGrant {
            expected: during.revision,
            scope: unrelated.clone(),
            granted: true,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(changed.scopes.contains(&unrelated));
    assert!(
        futures_util::poll!(revoke.as_mut()).is_pending(),
        "revocation acknowledgement still waits for admitted work"
    );
    assert_eq!(std::fs::read_to_string(&fixture.profile).unwrap(), source);
    evidence.release();
    let revoked = tokio::time::timeout(std::time::Duration::from_secs(10), revoke)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!revoked.scopes.contains(&scope));
    assert_eq!(
        call::<Preview>(&running, CallOrigin::Local, Operation::Preview, &bad)
            .await
            .unwrap()
            .unwrap_err(),
        Failure::Unauthorized
    );
    assert_eq!(std::fs::read_to_string(&fixture.profile).unwrap(), source);
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "One public owner lifecycle preserves the causal grant, source, and receipt sequence"
)]
async fn profile_commit_survives_reply_loss_and_directory_replacement_conflicts() {
    let fixture = fixture("http://127.0.0.1:1");
    let sources = ProfileCatalog::new(
        fixture.paths.clone(),
        rsi::ApplicationCatalogMetadata::default(),
    );
    let editable = sources
        .copy_host(
            &HostProfileId::new("fixture").unwrap(),
            &HostProfileId::new("editable").unwrap(),
        )
        .unwrap();
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let page = catalog(&running, CallOrigin::Local, "editable").await;
    let target = page
        .leaves
        .iter()
        .find(|leaf| leaf.target.leaf == "fixture-provider")
        .unwrap()
        .target
        .clone();
    grant(
        &running,
        Grant {
            principal: Principal::Local,
            scope: rsi_configuration_api::leaf::GrantScope::Profile {
                target: target.clone(),
                operation: ChangeKind::Disable,
            },
        },
        true,
    )
    .await;
    let input = PreviewRequest {
        target,
        change: Change::Enabled { enabled: false },
    };
    let preview: Preview = call(&running, CallOrigin::Local, Operation::Preview, &input)
        .await
        .unwrap()
        .unwrap();
    let parent = editable.parent().unwrap();
    let old = parent.with_file_name("old-editable");
    std::fs::rename(parent, &old).unwrap();
    std::fs::create_dir(parent).unwrap();
    let original = std::fs::read(old.join("host.profile.toml")).unwrap();
    std::fs::write(&editable, &original).unwrap();
    assert_eq!(
        call::<ChangeResult>(
            &running,
            CallOrigin::Local,
            Operation::Commit,
            &commit(&preview)
        )
        .await
        .unwrap()
        .unwrap_err(),
        Failure::Conflict
    );
    assert_eq!(std::fs::read(&editable).unwrap(), original);
    let preview: Preview = call(&running, CallOrigin::Local, Operation::Preview, &input)
        .await
        .unwrap()
        .unwrap();
    let commit = commit(&preview);
    let mut write = Box::pin(call::<ChangeResult>(
        &running,
        CallOrigin::Local,
        Operation::Commit,
        &commit,
    ));
    assert!(futures_util::poll!(write.as_mut()).is_pending());
    drop(write);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let page = match call::<Catalog>(
                &running,
                CallOrigin::Local,
                Operation::Catalog,
                &CatalogRequest {
                    profile: Some("editable".into()),
                    after: None,
                },
            )
            .await
            .unwrap()
            {
                Ok(page) => page,
                Err(Failure::Conflict) => {
                    tokio::task::yield_now().await;
                    continue;
                }
                Err(error) => panic!("unexpected catalog failure: {error:?}"),
            };
            if page
                .leaves
                .iter()
                .any(|leaf| leaf.target == input.target && !leaf.enabled)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_ne!(std::fs::read(&editable).unwrap(), original);
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn profile_leaf_stateless_previews_and_restart_observation_preserve_resident_session() {
    let (endpoint, provider) = super::provider().await;
    let fixture = fixture(&endpoint);
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let workspace = running
        .workspace_registry()
        .unwrap()
        .get_or_create(&fixture.workspace)
        .await
        .unwrap();
    let session = running
        .session_service()
        .unwrap()
        .create(rsi_session_protocol::CreateSession {
            fork: None,
            workspace_id: workspace.id,
            session_id: rsi_agent_session_protocol::SessionId::new("profile-resident").unwrap(),
            agent_preset_id: None,
        })
        .await
        .unwrap();
    super::run_message_to_terminal(&session, "profile-before").await;
    let before = session.inspect().await.unwrap();
    let mut query = CatalogRequest {
        profile: Some("fixture".into()),
        after: None,
    };
    let target = loop {
        let page: Catalog = call(&running, CallOrigin::Local, Operation::Catalog, &query)
            .await
            .unwrap()
            .unwrap();
        if let Some(leaf) = page
            .leaves
            .iter()
            .find(|leaf| leaf.target.leaf == "rsi-inspector-api")
        {
            break leaf.target.clone();
        }
        query.after = Some(page.next.unwrap());
    };
    grant(
        &running,
        Grant {
            principal: Principal::Local,
            scope: rsi_configuration_api::leaf::GrantScope::Profile {
                target: target.clone(),
                operation: ChangeKind::Disable,
            },
        },
        true,
    )
    .await;
    let request = PreviewRequest {
        target,
        change: Change::Enabled { enabled: false },
    };
    for _ in 0..260 {
        call::<Preview>(&running, CallOrigin::Local, Operation::Preview, &request)
            .await
            .unwrap()
            .unwrap();
    }
    let preview: Preview = call(&running, CallOrigin::Local, Operation::Preview, &request)
        .await
        .unwrap()
        .unwrap();
    let receipt: ChangeResult = call(
        &running,
        CallOrigin::Local,
        Operation::Commit,
        &commit(&preview),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(receipt.outcome, Outcome::Saved { .. }));
    assert!(matches!(
        running.reload().await.unwrap(),
        rsi_host::ReloadOutcome::RestartRequired(_)
    ));
    assert_eq!(session.inspect().await.unwrap(), before);
    assert!(running.shutdown().await.is_clean());
    provider.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_scope_roundtrip_keeps_profile_authority_separate_and_requires_local_issuance() {
    use rsi_configuration_api::leaf::GrantScope;
    let fixture = fixture("http://127.0.0.1:1");
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let device = running
        .device_administration()
        .unwrap()
        .register("ssh-grantee")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    let target = serde_json::from_value(json!("a".repeat(32))).unwrap();
    let scopes = [
        GrantScope::SshUse { target },
        GrantScope::SshManage {
            target: serde_json::from_value(json!("a".repeat(32))).unwrap(),
        },
    ];
    for scope in scopes {
        let grant_scope = Grant {
            principal: Principal::Device(device.record.id.clone()),
            scope,
        };
        assert!(matches!(
            call::<Grants>(
                &running,
                origin.clone(),
                Operation::SetGrant,
                &SetGrant {
                    expected: "0".into(),
                    scope: grant_scope.clone(),
                    granted: true
                }
            )
            .await,
            Err(ApiError::Unauthorized)
        ));
        grant(&running, grant_scope, true).await;
    }
    let grants: Grants = call(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(grants.scopes.len(), 2);
    assert!(
        catalog(&running, CallOrigin::Local, "fixture")
            .await
            .leaves
            .iter()
            .all(|leaf| leaf.allowed.is_empty())
    );
    assert!(running.shutdown().await.is_clean());
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let restored: Grants = call(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.scopes, grants.scopes);
    grant(&running, restored.scopes[0].clone(), false).await;
    let remaining: Grants = call(&running, CallOrigin::Local, Operation::Grants, &json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remaining.scopes, vec![restored.scopes[1].clone()]);
    assert!(running.shutdown().await.is_clean());
}

#[cfg(feature = "full")]
#[path = "ssh_targets.rs"]
mod ssh_targets;

#[path = "mcp_ssh.rs"]
mod mcp_ssh;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[expect(
    clippy::too_many_lines,
    reason = "One owner proves Device saturation, Local admission and slot release through actual prepared work"
)]
async fn saturated_device_preparation_preserves_local_admission_and_releases_slots() {
    let fixture = fixture("http://127.0.0.1:1");
    let mut source = std::fs::read_to_string(&fixture.profile).unwrap();
    source.push_str(
        "\n[[steps]]\nkind='plugin'\nid='slow'\nplugin='fixture.slow'\nconfig={pause=false}\n",
    );
    std::fs::write(&fixture.profile, source).unwrap();
    let evidence = Arc::new(Preparation::default());
    let _release = Release(evidence.clone());
    let mut builder = rsi::StandardAddonBuilder::new("fixture.capacity");
    builder
        .register_linked(
            "fixture.slow",
            "1",
            rsi_meta::UpdateMode::Replayable,
            Arc::new(SlowFactory(evidence.clone())),
        )
        .unwrap();
    let running = Arc::new(
        RunningRsi::boot_host_profile(
            composition(fixture.paths.clone())
                .with_addons(rsi::StandardAddonSet::new([builder.build().unwrap()]).unwrap()),
            &host_profile(&fixture),
        )
        .await
        .unwrap(),
    );
    let device = running
        .device_administration()
        .unwrap()
        .register("saturation")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    raw(
        &running,
        CallOrigin::Local,
        rsi_configuration_api::ConfigurationOperation::SetGrant.spec(),
        &json!({"device":device.record.id,"expected_revision":"0","granted":true}),
    )
    .await
    .unwrap();
    let mut query = CatalogRequest {
        profile: Some("fixture".into()),
        after: None,
    };
    let target = loop {
        let page: Catalog = call(&running, CallOrigin::Local, Operation::Catalog, &query)
            .await
            .unwrap()
            .unwrap();
        if let Some(leaf) = page.leaves.iter().find(|leaf| leaf.target.leaf == "slow") {
            break leaf.target.clone();
        }
        query.after = Some(page.next.unwrap());
    };
    for principal in [
        Principal::Local,
        Principal::Device(device.record.id.clone()),
    ] {
        grant(
            &running,
            Grant {
                principal,
                scope: GrantScope::Profile {
                    target: target.clone(),
                    operation: ChangeKind::Configuration,
                },
            },
            true,
        )
        .await;
    }
    let request = PreviewRequest {
        target: target.clone(),
        change: Change::Configuration {
            value: json!({"pause":true}),
        },
    };
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let running = running.clone();
        let origin = origin.clone();
        let request = request.clone();
        tasks.push(tokio::spawn(async move {
            call::<Preview>(&running, origin, Operation::Preview, &request).await
        }));
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            evidence.entered.notified(),
        )
        .await
        .unwrap();
    }
    assert!(matches!(
        call::<Preview>(&running, origin.clone(), Operation::Preview, &request).await,
        Err(ApiError::Capacity)
    ));
    let local = PreviewRequest {
        target,
        change: Change::Configuration {
            value: json!({"pause":false}),
        },
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        call::<Preview>(&running, CallOrigin::Local, Operation::Preview, &local),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    evidence.release();
    for task in tasks {
        task.await.unwrap().unwrap().unwrap();
    }
    call::<Preview>(&running, origin.clone(), Operation::Preview, &local)
        .await
        .unwrap()
        .unwrap();
    *evidence.released.lock().unwrap() = false;
    let mut local_tasks = Vec::new();
    for _ in 0..2 {
        let running = running.clone();
        let request = request.clone();
        local_tasks.push(tokio::spawn(async move {
            call::<Preview>(&running, CallOrigin::Local, Operation::Preview, &request).await
        }));
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            evidence.entered.notified(),
        )
        .await
        .unwrap();
    }
    // Authentication precedes Local quota admission, even when operators occupy both slots.
    assert!(matches!(
        call::<Grants>(&running, origin, Operation::Grants, &json!({})).await,
        Err(ApiError::Unauthorized)
    ));
    evidence.release();
    for task in local_tasks {
        task.await.unwrap().unwrap().unwrap();
    }
    let running = Arc::try_unwrap(running).expect("all Device waiters joined");
    assert!(running.shutdown().await.is_clean());
}
