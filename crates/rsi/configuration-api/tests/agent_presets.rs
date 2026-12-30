use async_trait::async_trait;
use rsi_agent_session_protocol::AgentPresetId;
use rsi_api_protocol::{
    ApiClient, ApiError, ApiMessage, ApiOutput, ByteBudget, ConnectionDescription,
    OperationCatalog, OperationClass, OperationSpec, Result, RetainedBytes,
};
use rsi_configuration_api::agent_presets::{
    AgentPresetDelete, AgentPresetDocumentError, AgentPresetDraft, AgentPresetEditError,
    AgentPresetPut, AgentPresetsClient, AgentPresetsOperation,
};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Debug)]
struct Reply {
    description: ConnectionDescription,
    value: Value,
    domain_error: bool,
}

#[async_trait]
impl ApiClient for Reply {
    fn description(&self) -> &ConnectionDescription {
        &self.description
    }
    async fn operations(&self) -> Result<OperationCatalog> {
        OperationCatalog::new(vec![
            AgentPresetsOperation::List.spec(),
            AgentPresetsOperation::SetLegacy.spec(),
            AgentPresetsOperation::Resolve.spec(),
            AgentPresetsOperation::Document.spec(),
            AgentPresetsOperation::Form.spec(),
            AgentPresetsOperation::Put.spec(),
            AgentPresetsOperation::Delete.spec(),
        ])
    }
    fn input_budget(&self, _: OperationClass) -> ByteBudget {
        ByteBudget::default()
    }
    async fn call(&self, spec: &OperationSpec, _: RetainedBytes) -> Result<ApiOutput> {
        let json = ByteBudget::default().encode(&self.value, spec.maximum_response_bytes)?;
        if self.domain_error {
            Err(ApiError::Domain(json))
        } else {
            Ok(ApiOutput::Reply(ApiMessage { json, binary: None }))
        }
    }
}

fn client(value: Value, domain_error: bool) -> AgentPresetsClient {
    AgentPresetsClient::new(Arc::new(Reply {
        description: ConnectionDescription {
            wire_version: 1,
            endpoint_id: rsi_api_protocol::EndpointId::from_bytes([1; 16]),
            host_epoch: rsi_api_protocol::HostEpoch::from_bytes([2; 16]),
        },
        value,
        domain_error,
    }))
}

#[tokio::test]
async fn list_keeps_uninstalled_defaults_and_rejects_duplicate_or_excess_rows() {
    let response = |rows: &[Value]| {
        json!({
            "default":"missing", "legacy_enabled":false, "version":{"scope_id":"a".repeat(32),"revision":7},
            "presets":rows,
        })
    };
    let mut rows: Vec<_> = (0..256)
        .map(|index| {
            json!({
                "id":format!("preset-{index}"), "source":"user","visibility":"offered",
                "name":null, "description":null, "broken":null,
            })
        })
        .collect();
    let list = client(response(&rows), false).list().await.unwrap();
    assert_eq!(list.presets.len(), 256);
    assert_eq!(list.default.as_str(), "missing");
    assert_eq!(list.version.revision, 7);
    let mut extra = rows[0].clone();
    extra["id"] = json!("extra");
    rows.push(extra);
    assert!(matches!(
        client(response(&rows), false).list().await,
        Err(ApiError::Invalid(_))
    ));
    rows.truncate(2);
    rows[1] = rows[0].clone();
    assert!(matches!(
        client(response(&rows), false).list().await,
        Err(ApiError::Invalid(_))
    ));
}

#[tokio::test]
async fn resolve_correlates_an_explicit_identity_and_preserves_absence() {
    let id = AgentPresetId::new("standard").unwrap();
    assert!(
        client(Value::Null, false)
            .resolve(Some(&id))
            .await
            .unwrap()
            .is_none()
    );
    let wrong = client(json!({"id":"custom"}), false);
    assert!(matches!(
        wrong.resolve(Some(&id)).await,
        Err(ApiError::Invalid(_))
    ));
    assert_eq!(
        wrong.resolve(None).await.unwrap().unwrap().id.as_str(),
        "custom"
    );
}

#[tokio::test]
async fn document_checks_response_identity_and_preserves_definite_lookup_errors() {
    let id = AgentPresetId::new("standard").unwrap();
    let doc = json!({"id":"standard","format":"toml","content":"format = 1\n","controls":[],"revision":null,"name":null,"description":null});
    assert_eq!(
        client(doc.clone(), false)
            .document(&id)
            .await
            .unwrap()
            .unwrap()
            .content,
        "format = 1\n"
    );
    for (field, value) in [("id", "alternate"), ("format", "yaml")] {
        let mut wrong = doc.clone();
        wrong[field] = json!(value);
        assert!(matches!(
            client(wrong, false).document(&id).await,
            Err(ApiError::Invalid(_))
        ));
    }
    assert!(matches!(
        client(json!({"code":"not_found"}), true)
            .document(&id)
            .await
            .unwrap(),
        Err(AgentPresetDocumentError::NotFound)
    ));
    assert!(
        matches!(client(json!({"code":"broken","reason":"invalid source"}), true).document(&id).await.unwrap(), Err(AgentPresetDocumentError::Broken { reason }) if reason == "invalid source")
    );
}

#[tokio::test]
async fn preset_edits_distinguish_conflicts_from_lost_or_mismatched_receipts() {
    let id = AgentPresetId::new("mine").unwrap();
    let save = AgentPresetPut::Edit {
        id: id.clone(),
        expected: "opened".into(),
        draft: AgentPresetDraft {
            content: "format = 1".into(),
            changes: std::collections::BTreeMap::new(),
        },
    };
    let delete = AgentPresetDelete {
        id,
        expected: "opened".into(),
    };
    assert!(matches!(
        client(json!({"code":"conflict"}), true)
            .put(&save)
            .await
            .unwrap(),
        Err(AgentPresetEditError::Conflict)
    ));
    for receipt in [
        json!({"id":"other"}),
        json!({"id":"mine","extra":1}),
        Value::Null,
    ] {
        let mismatched = client(receipt, false);
        assert!(matches!(
            mismatched.put(&save).await,
            Err(ApiError::OutcomeUnknown)
        ));
        assert!(matches!(
            mismatched.delete(&delete).await,
            Err(ApiError::OutcomeUnknown)
        ));
    }
    let confirmed = client(json!({"id":"mine"}), false);
    assert_eq!(confirmed.put(&save).await.unwrap().unwrap().id, delete.id);
    assert_eq!(
        confirmed.delete(&delete).await.unwrap().unwrap().id,
        delete.id
    );
}

#[test]
fn preset_mutations_require_an_unambiguous_target_and_precondition() {
    for input in [
        json!({"action":"edit","id":"mine","draft":{"content":"format = 1"}}),
        json!({"action":"copy","id":"../mine","source":"standard"}),
        json!({"action":"copy","id":"mine","source":"standard","expected":"unused"}),
    ] {
        assert!(serde_json::from_value::<AgentPresetPut>(input).is_err());
    }
    assert!(serde_json::from_value::<AgentPresetDelete>(json!({"id":"mine"})).is_err());
}
