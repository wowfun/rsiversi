use super::*;
use rsi_api_protocol::{ApiError, ApiOutput, ByteBudget, CallOrigin, DeviceId, OperationSpec};
use rsi_directory_picker_api::Operation;
use serde_json::{Value, json};
async fn wire(
    running: &RunningRsi,
    origin: CallOrigin,
    spec: OperationSpec,
    input: Value,
) -> Result<Value, ApiError> {
    let input = if spec.id.domain() == "directory-picker" {
        json!({"location":{"kind":"local"},"request":input})
    } else {
        input
    };
    wire_at(running, origin, spec, input).await
}
async fn wire_at(
    running: &RunningRsi,
    origin: CallOrigin,
    spec: OperationSpec,
    input: Value,
) -> Result<Value, ApiError> {
    let payload = ByteBudget::default().encode(&input, spec.maximum_request_bytes)?;
    let ApiOutput::Reply(reply) = running
        .api_dispatch()
        .unwrap()
        .admit(&spec.call(), origin)?
        .invoke(payload)
        .await?
    else {
        panic!("finite directory API")
    };
    Ok(serde_json::from_slice(reply.json.as_bytes()).unwrap())
}

async fn set_configuration_grant(
    running: &RunningRsi,
    device: &DeviceId,
    expected_revision: &str,
    granted: bool,
) {
    wire(
        running,
        CallOrigin::Local,
        rsi_configuration_api::ConfigurationOperation::SetGrant.spec(),
        json!({"device":device,"expected_revision":expected_revision,"granted":granted}),
    )
    .await
    .unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn target_picker_checks_use_before_connection_lookup_and_local_grants_do_not_substitute() {
    let fixture = fixture("http://127.0.0.1:1");
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    let device = running
        .device_administration()
        .unwrap()
        .register("target-picker")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    let location = json!({"kind":"ssh","target":"b".repeat(32)});
    let status = |request| json!({"location":location,"request":request});
    // The same path exists locally. No connection or missing Use may select it.
    for configuration in [false, true] {
        if configuration {
            wire_at(
                &running,
                CallOrigin::Local,
                rsi_configuration_api::ConfigurationOperation::SetGrant.spec(),
                json!({"device":device.record.id,"expected_revision":"0","granted":true}),
            )
            .await
            .unwrap();
        }
        let observed = wire_at(
            &running,
            origin.clone(),
            Operation::Status.spec(),
            status(Value::Null),
        )
        .await
        .unwrap();
        assert_eq!(observed, json!({"supported":true,"allowed":false}));
        for (operation, request) in [
            (Operation::List, json!({"path":fixture.workspace})),
            (
                Operation::Create,
                json!({"parent":fixture.workspace,"name":"remote-only"}),
            ),
        ] {
            assert!(matches!(
                wire_at(&running, origin.clone(), operation.spec(), status(request)).await,
                Err(ApiError::Unauthorized)
            ));
        }
    }
    let scope = json!({"principal":{"kind":"device","id":device.record.id},"scope":{"kind":"ssh_use","target":"b".repeat(32)}});
    for (revision, granted) in [("0", true), ("1", false)] {
        wire_at(
            &running,
            CallOrigin::Local,
            rsi_configuration_api::leaf::Operation::SetGrant.spec(),
            json!({"expected":revision,"scope":scope,"granted":granted}),
        )
        .await
        .unwrap();
        let observed = wire_at(
            &running,
            origin.clone(),
            Operation::Status.spec(),
            status(Value::Null),
        )
        .await
        .unwrap();
        assert_eq!(observed["allowed"], granted);
        let listed = wire_at(
            &running,
            origin.clone(),
            Operation::List.spec(),
            status(json!({"path":fixture.workspace})),
        )
        .await;
        assert!(if granted {
            matches!(listed, Err(ApiError::Unavailable))
        } else {
            matches!(listed, Err(ApiError::Unauthorized))
        });
    }
    assert!(!fixture.workspace.join("remote-only").exists());
    assert!(running.shutdown().await.is_clean());
}
#[tokio::test]
async fn ssh_environment_disables_local_application_handoffs() {
    // Exercise the real dispatch policy without changing the test runner's environment.
    if std::env::var_os("RSI_TEST_SSH_PICKER").is_none() {
        for key in ["SSH_CONNECTION", "SSH_TTY"] {
            assert!(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "directory_picker::ssh_environment_disables_local_application_handoffs"
                    ])
                    .env("RSI_TEST_SSH_PICKER", "1")
                    .env("DISPLAY", ":0")
                    .env_remove("SSH_CONNECTION")
                    .env_remove("SSH_TTY")
                    .env(key, "fixture")
                    .status()
                    .unwrap()
                    .success()
            );
        }
        return;
    }
    let fixture = fixture("http://127.0.0.1:1");
    let running =
        RunningRsi::boot_host_profile(composition(fixture.paths.clone()), &host_profile(&fixture))
            .await
            .unwrap();
    assert_eq!(
        wire_at(
            &running,
            CallOrigin::Local,
            Operation::Apps.spec(),
            Value::Null
        )
        .await
        .unwrap(),
        json!([])
    );
    // An invalid target can never launch a real application, even on regression.
    for (op, request) in [
        (Operation::Reveal, json!("")),
        (
            Operation::OpenApp,
            json!({"app_id":"file-manager","path":""}),
        ),
    ] {
        let error = wire_at(&running, CallOrigin::Local, op.spec(), request)
            .await
            .unwrap_err();
        let ApiError::Domain(body) = error else {
            panic!("{error:?}")
        };
        assert_eq!(
            serde_json::from_slice::<Value>(body.as_bytes()).unwrap(),
            json!({"kind":"desktop_unavailable"})
        );
    }
    assert!(running.shutdown().await.is_clean());
}

#[tokio::test]
async fn directory_discovery_and_single_creation_require_actual_configuration_grants() {
    let fixture = fixture("http://127.0.0.1:1");
    let composition = composition(fixture.paths.clone())
        .with_user_home(Some(fixture.workspace.clone()))
        .unwrap();
    let running = RunningRsi::boot_host_profile(composition, &host_profile(&fixture))
        .await
        .unwrap();
    let device = running
        .device_administration()
        .unwrap()
        .register("directory-picker")
        .await
        .unwrap();
    let origin = CallOrigin::Device(
        running
            .device_authentication()
            .unwrap()
            .authenticate(&device.token)
            .unwrap(),
    );
    let status = wire(
        &running,
        origin.clone(),
        Operation::Status.spec(),
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(
        status,
        json!({"supported":cfg!(any(unix, windows)),"allowed":false})
    );
    assert!(matches!(
        wire(
            &running,
            origin.clone(),
            Operation::List.spec(),
            json!({"path":null})
        )
        .await,
        Err(ApiError::Unauthorized)
    ));
    assert!(matches!(
        wire(
            &running,
            origin.clone(),
            Operation::Create.spec(),
            json!({"parent":fixture.workspace,"name":"ungranted"})
        )
        .await,
        Err(ApiError::Unauthorized)
    ));
    assert!(!fixture.workspace.join("ungranted").exists());
    set_configuration_grant(&running, &device.record.id, "0", true).await;
    assert!(matches!(
        wire_at(
            &running,
            origin.clone(),
            Operation::Reveal.spec(),
            json!(fixture.workspace)
        )
        .await,
        Err(ApiError::Unauthorized)
    ));
    assert_eq!(
        wire_at(
            &running,
            origin.clone(),
            Operation::Apps.spec(),
            Value::Null
        )
        .await
        .unwrap(),
        json!([])
    );
    assert!(matches!(
        wire_at(
            &running,
            origin.clone(),
            Operation::OpenApp.spec(),
            json!({"app_id":"file-manager","path":fixture.workspace})
        )
        .await,
        Err(ApiError::Unauthorized)
    ));
    let listing = wire(
        &running,
        origin.clone(),
        Operation::List.spec(),
        json!({"path":null}),
    )
    .await
    .unwrap();
    assert_eq!(listing["path"], fixture.workspace.to_str().unwrap());
    let created = wire(
        &running,
        origin.clone(),
        Operation::Create.spec(),
        json!({"parent":fixture.workspace,"name":"picked"}),
    )
    .await
    .unwrap();
    assert_eq!(
        created["path"],
        fixture.workspace.join("picked").to_str().unwrap()
    );
    assert!(fixture.workspace.join("picked").is_dir());
    set_configuration_grant(&running, &device.record.id, "1", false).await;
    assert!(matches!(
        wire(
            &running,
            origin,
            Operation::List.spec(),
            json!({"path":null})
        )
        .await,
        Err(ApiError::Unauthorized)
    ));
    assert!(running.shutdown().await.is_clean());
}
