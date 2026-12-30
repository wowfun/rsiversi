use super::*;
use serde_json::Value;

async fn client(host: &rsi_host::RunningHost, owner: bool, revision: &str) -> Client {
    let devices = host.lookup_local::<DeviceAdministrationContract>().unwrap();
    let registered = if owner {
        devices.rotate_managed("local-web", "Owner").await.unwrap()
    } else {
        devices.register("Paired").await.unwrap()
    };
    let origin = CallOrigin::Device(
        host.lookup_local::<DeviceAuthenticationContract>()
            .unwrap()
            .authenticate(&registered.token)
            .unwrap(),
    );
    host.lookup_local::<rsi_configuration_access::ConfigurationAccessContract>()
        .unwrap()
        .set_grant(&CallOrigin::Local, registered.record.id, revision, true)
        .unwrap()
        .await
        .unwrap();
    let dispatch = host.lookup_local::<ApiDispatchContract>().unwrap();
    Client {
        description: (*host
            .lookup_local::<ConnectionDescriptionContract>()
            .unwrap())
        .clone(),
        operations: dispatch.operations().unwrap().clone(),
        dispatch,
        origin,
    }
}
async fn request(client: &Client, operation: McpOperation, input: Value) -> Result<Value> {
    call_json::<_, Value, Value>(client, &operation.spec(), &input)
        .await?
        .map_err(|error| ApiError::Invalid(error.to_string()))
}

#[tokio::test]
async fn managed_stdio_requires_explicit_confirmation_and_a_pairing_grant_cannot_launch_or_view_it()
{
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let host = composition(&root)
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&host).await;
    let owner = client(&host, true, "0").await;
    let paired = client(&host, false, "1").await;
    let initial = request(&owner, McpOperation::Read, json!({}))
        .await
        .unwrap();
    assert_eq!(initial["can_manage_stdio"], true);
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../rsi-mcp/core/tests/support/stdio.py")
        .canonicalize()
        .unwrap();
    let command = json!({
        "id":"private","enabled":true, "tools":["echo"],
        "transport":{"kind":"stdio","program":"/usr/bin/python3","arguments":["-u",script,"modern"],"cwd":root}
    });
    let mut change = json!({"expected":initial["version"],"change":{"action":"upsert","server":command,"secrets":{"TOKEN":"fixture-private-value"}}});
    assert!(matches!(
        request(&owner, McpOperation::Save, change.clone()).await,
        Err(ApiError::Invalid(_))
    ));
    change["change"]["confirm_stdio"] = true.into();
    assert_eq!(
        request(&paired, McpOperation::Scan, json!({})).await,
        Err(ApiError::Unauthorized)
    );
    assert_eq!(
        request(&paired, McpOperation::Save, change.clone()).await,
        Err(ApiError::Unauthorized)
    );
    let result = request(&owner, McpOperation::Save, change).await.unwrap();
    assert_eq!(result["convergence"]["state"], "applied", "{result}");
    assert!(!result.to_string().contains("fixture-private-value"));
    let visible = &result["saved"];
    let id = json!({"expected":visible["version"],"id":"private"});
    let actual = request(&paired, McpOperation::Read, json!({}))
        .await
        .unwrap();
    assert_eq!(actual["can_manage_stdio"], false);
    assert_eq!(actual["servers"], json!([]));
    assert!(!actual.to_string().contains("python3"));
    assert_eq!(
        request(&paired, McpOperation::Probe, id.clone()).await,
        Err(ApiError::Unauthorized)
    );
    assert_eq!(
        request(&paired, McpOperation::Refresh, json!({"server":"private"})).await,
        Err(ApiError::Unauthorized)
    );
    assert_eq!(
        request(
            &paired,
            McpOperation::Refresh,
            json!({"server":"private","expected":visible["version"]})
        )
        .await,
        Err(ApiError::Unauthorized)
    );
    assert_eq!(
        request(
            &paired,
            McpOperation::Save,
            json!({"expected":visible["version"],"change":{"action":"remove","id":"private"}})
        )
        .await,
        Err(ApiError::Unauthorized)
    );
    assert_eq!(
        request(&owner, McpOperation::Probe, id).await.unwrap()["state"],
        "passed"
    );
    let after = request(&owner, McpOperation::Read, json!({}))
        .await
        .unwrap();
    assert_eq!(after, visible.clone());
    assert!(host.shutdown().await.is_clean());
}

#[tokio::test]
async fn browser_refresh_cannot_launch_a_replacement_command_without_review() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../rsi-mcp/core/tests/support/stdio.py")
        .canonicalize()
        .unwrap();
    let command = |id: &str, output: &Path| {
        json!({"id":id,"enabled":true,"tools":["echo"],
            "transport":{"kind":"stdio","program":"/usr/bin/python3","cwd":root,
                         "arguments":["-u",script,"private",output]}})
    };
    let fixed = root.join("fixed");
    let profile = Profile::program([rsi_host::ProfileStep::Patch(
        rsi_host::ProfilePatch::ReplaceConfig {
            target: "rsi-mcp".into(),
            config: json!({"servers":[command("fixed",&fixed)]}),
        },
    )]);
    let host = composition(&root)
        .build()
        .unwrap()
        .start(profile)
        .await
        .unwrap();
    product::ready(&host).await;
    let owner = client(&host, true, "0").await;
    let initial = request(&owner, McpOperation::Read, json!({}))
        .await
        .unwrap();
    let marker = root.join("replacement");
    let edit = |version: &Value, output: &Path| {
        json!({"expected":version,"change":{"action":"upsert","confirm_stdio":true,
                                           "server":command("private",output)}})
    };
    let reviewed = request(
        &owner,
        McpOperation::Save,
        edit(&initial["version"], &root.join("reviewed")),
    )
    .await
    .unwrap();
    let previous = &reviewed["saved"]["version"];
    let replaced = request(&owner, McpOperation::Save, edit(previous, &marker))
        .await
        .unwrap();
    assert_eq!(replaced["convergence"]["state"], "applied");
    std::fs::remove_file(&marker).unwrap();

    let unconfirmed = request(&owner, McpOperation::Refresh, json!({"server":"private"})).await;
    assert!(
        !marker.exists(),
        "an ID-only browser request started the new command"
    );
    assert_eq!(unconfirmed, Err(ApiError::Unauthorized));
    assert!(matches!(
        request(&owner, McpOperation::Refresh, json!({"expected":previous})).await,
        Err(ApiError::Invalid(_))
    ));
    let confirmation = |expected: &Value| json!({"server":"private","expected":expected});
    let stale = request(&owner, McpOperation::Refresh, confirmation(previous))
        .await
        .unwrap();
    assert_eq!(stale["error"], "catalog_changed");
    assert_eq!(stale["status"]["settings_pending"], true);
    assert_eq!(stale["status"]["fresh_error"], "catalog_changed");
    assert_eq!(stale["status"]["fresh_ready"], false);
    assert!(!marker.exists());
    let current = &replaced["saved"]["version"];
    std::fs::remove_file(&fixed).unwrap();
    let outside = request(
        &owner,
        McpOperation::Refresh,
        json!({"server":"fixed","expected":current}),
    )
    .await
    .unwrap();
    assert_eq!(outside["error"], "not_found");
    assert!(!fixed.exists());
    let accepted = request(&owner, McpOperation::Refresh, confirmation(current))
        .await
        .unwrap();
    assert!(accepted["error"].is_null());
    assert_eq!(accepted["status"]["settings_pending"], false);
    assert_eq!(accepted["status"]["fresh_ready"], true);
    std::fs::remove_file(&marker).unwrap();

    let local = Client {
        origin: CallOrigin::Local,
        ..owner
    };
    let accepted = request(&local, McpOperation::Refresh, json!({"server":"private"}))
        .await
        .unwrap();
    assert!(accepted["error"].is_null());
    assert!(marker.exists());
    assert!(host.shutdown().await.is_clean());
}

#[tokio::test]
async fn staged_http_token_is_immediately_probeable_and_never_rebound_to_a_different_url() {
    use rsi_credentials_protocol::{
        CredentialAvailability, CredentialRef, CredentialsStatusContract,
    };
    let fixture = HttpFixture::start(Mode::default()).await;
    let temporary = tempfile::tempdir().unwrap();
    let host = composition(temporary.path())
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&host).await;
    let paired = client(&host, false, "0").await;
    let initial = request(&paired, McpOperation::Read, json!({}))
        .await
        .unwrap();
    let save = json!({"expected":initial["version"],"change":{"action":"upsert","server":fixture.config().servers[0],"secrets":{"bearer":"fixture-secret"}}});
    let committed = request(&paired, McpOperation::Save, save.clone())
        .await
        .unwrap();
    assert_eq!(committed["convergence"]["state"], "applied", "{committed}");
    let saved = &committed["saved"];
    let mut server = saved["servers"][0].clone();
    assert_eq!(server["transport"]["credential"]["owner"], "rsi.mcp");
    assert!(!saved.to_string().contains("fixture-secret"));
    assert!(matches!(
        request(&paired, McpOperation::Save, save).await,
        Err(ApiError::Invalid(_))
    ));
    let probe = request(
        &paired,
        McpOperation::Probe,
        json!({"expected":saved["version"],"id":"fixture"}),
    )
    .await
    .unwrap();
    assert_eq!(probe["state"], "passed", "{probe}");
    assert!(fixture.credentials_seen.load(Ordering::Acquire) > 0);
    server["transport"]["url"] = "https://other.invalid".into();
    assert_eq!(
        request(
            &paired,
            McpOperation::Save,
            json!({"expected":saved["version"],"change":{"action":"upsert","server":server}})
        )
        .await,
        Err(ApiError::Unauthorized)
    );
    let status = host.lookup_local::<CredentialsStatusContract>().unwrap();
    let reference: CredentialRef =
        serde_json::from_value(server["transport"]["credential"].clone()).unwrap();
    assert!(matches!(
        status.status(&reference).await.unwrap().availability,
        CredentialAvailability::Configured { .. }
    ));
    let replaced=request(&paired,McpOperation::Save,json!({
       "expected":saved["version"],
       "change":{"action":"upsert","server":saved["servers"][0],"secrets":{"bearer":"fixture-secret"}}
    })).await.unwrap();
    assert_eq!(replaced["credentials_retained"], false);
    let replacement: CredentialRef =
        serde_json::from_value(replaced["saved"]["servers"][0]["transport"]["credential"].clone())
            .unwrap();
    assert_ne!(replacement, reference);
    assert_eq!(
        status.status(&reference).await.unwrap().availability,
        CredentialAvailability::Missing
    );
    assert!(matches!(
        status.status(&replacement).await.unwrap().availability,
        CredentialAvailability::Configured { .. }
    ));
    let removed = request(
        &paired,
        McpOperation::Save,
        json!({
           "expected":replaced["saved"]["version"],
           "change":{"action":"remove","id":"fixture"}
        }),
    )
    .await
    .unwrap();
    assert_eq!(removed["credentials_retained"], false);
    assert_eq!(
        status.status(&replacement).await.unwrap().availability,
        CredentialAvailability::Missing
    );
    drop(status);
    assert!(host.shutdown().await.is_clean());
    fixture.shutdown().await;
}

#[tokio::test]
async fn dropping_the_import_reply_after_admission_commits_one_inert_batch() {
    let temporary = tempfile::tempdir().unwrap();
    let host = composition(temporary.path())
        .build()
        .unwrap()
        .start(Profile::default())
        .await
        .unwrap();
    product::ready(&host).await;
    let owner = client(&host, true, "0").await;
    let settings = host
        .lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.mcp")
        .unwrap();
    let version = settings.get().unwrap().version();
    let servers = json!([
        {"id":"editor","enabled":false,"transport":{"kind":"stdio","program":"/does/not/run","cwd":"/"}},
        {"id":"remote","enabled":false,"transport":{"kind":"streamable_http","url":"https://example.invalid/mcp"}}
    ]);
    {
        // This current-thread runtime cannot run the retained save until the caller yields.
        let mut response = Box::pin(request(
            &owner,
            McpOperation::Save,
            json!({
                 "expected":version,"change":{"action":"import","servers":servers}
            }),
        ));
        assert!(futures_util::poll!(response.as_mut()).is_pending());
    }
    let changed = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        settings.wait_for_change(Some(version.revision)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(changed.version().revision, version.revision + 1);
    let visible = request(&owner, McpOperation::Read, json!({}))
        .await
        .unwrap();
    assert_eq!(
        visible["version"],
        serde_json::to_value(changed.version()).unwrap()
    );
    assert_eq!(visible["servers"].as_array().unwrap().len(), 2);
    for (index, row) in visible["servers"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["id"], servers[index]["id"]);
        assert_eq!(row["enabled"], false);
    }
    drop(settings);
    assert!(host.shutdown().await.is_clean());
}
