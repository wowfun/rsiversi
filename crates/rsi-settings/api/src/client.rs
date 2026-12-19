use crate::wire::{Clear, Failure, List, Operation, Read, Replace, ResetField, SetFields};
use async_trait::async_trait;
use futures_util::TryStreamExt;
use rsi_api_protocol::{ApiClient, ApiClientContract, ApiError, ApiOutput, call_json};
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation};
use rsi_settings_protocol::{
    Result, SettingsAccess, SettingsAccessContract, SettingsDescription, SettingsError,
    SettingsPage, SettingsSnapshot, SettingsVersion, validate_namespace, validate_section,
    validate_settings_page,
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

/// Namespace projection client over one negotiated generic connection.
#[derive(Debug)]
pub struct SettingsClient {
    api: Arc<dyn ApiClient>,
}
impl SettingsClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync>(
        &self,
        operation: Operation,
        namespace: &str,
        expected: Option<&SettingsVersion>,
        request: &I,
    ) -> Result<SettingsSnapshot> {
        let snapshot = call_json::<_, SettingsSnapshot, Failure>(
            self.api.as_ref(),
            &operation.spec(),
            request,
        )
        .await
        .map_err(SettingsError::Api)?
        .map_err(|failure| failure.into_error(namespace, expected))?;
        if expected.is_some_and(|version| {
            snapshot.scope_id != version.scope_id
                || Some(snapshot.revision) != version.revision.checked_add(1)
        }) {
            return Err(SettingsError::Api(ApiError::OutcomeUnknown));
        }
        Ok(snapshot)
    }
}
#[async_trait]
impl SettingsAccess for SettingsClient {
    async fn list(&self, after: Option<&str>, limit: usize) -> Result<SettingsPage> {
        validate_settings_page(after, limit)?;
        let page = call_json::<_, SettingsPage, Failure>(
            self.api.as_ref(),
            &Operation::List.spec(),
            &List {
                after: after.map(str::to_owned),
                limit,
            },
        )
        .await
        .map_err(SettingsError::Api)?
        .map_err(|failure| failure.into_error("discovery", None))?;
        page.validate(after, limit).map_err(|_| {
            SettingsError::Api(ApiError::Invalid("invalid Settings discovery page".into()))
        })?;
        Ok(page)
    }
    async fn describe(&self, namespace: &str) -> Result<SettingsDescription> {
        validate_namespace(namespace)?;
        let description = call_json::<_, SettingsDescription, Failure>(
            self.api.as_ref(),
            &Operation::Describe.spec(),
            &Read {
                namespace: namespace.into(),
            },
        )
        .await
        .map_err(SettingsError::Api)?
        .map_err(|failure| failure.into_error(namespace, None))?;
        description.validate(namespace).map_err(|_| {
            SettingsError::Api(ApiError::Invalid("invalid Settings description".into()))
        })?;
        Ok(description)
    }
    async fn read(&self, namespace: &str) -> Result<SettingsSnapshot> {
        validate_namespace(namespace)?;
        self.call(
            Operation::Read,
            namespace,
            None,
            &Read {
                namespace: namespace.into(),
            },
        )
        .await
    }
    async fn observe(&self, namespace: &str) -> Result<rsi_settings_protocol::SettingsObservation> {
        validate_namespace(namespace)?;
        let spec = Operation::Observe.spec();
        let input = self
            .api
            .input_budget(spec.class)
            .encode(
                &Read {
                    namespace: namespace.into(),
                },
                spec.maximum_request_bytes,
            )
            .map_err(SettingsError::Api)?;
        let namespace = namespace.to_owned();
        let failure = move |error| match error {
            ApiError::Domain(bytes) => match serde_json::from_slice::<Failure>(bytes.as_bytes()) {
                Ok(reason) => reason.into_error(&namespace, None),
                Err(_) => SettingsError::Api(ApiError::Invalid("invalid Settings failure".into())),
            },
            error => SettingsError::Api(error),
        };
        let ApiOutput::Stream(items) = self.api.call(&spec, input).await.map_err(&failure)? else {
            return Err(SettingsError::Api(ApiError::CallShapeMismatch));
        };
        let snapshots = items.map_err(failure).and_then(|item| async move {
            let malformed =
                || SettingsError::Api(ApiError::Invalid("invalid Settings snapshot".into()));
            if item.binary.is_some() {
                return Err(malformed());
            }
            serde_json::from_slice(item.json.as_bytes()).map_err(|_| malformed())
        });
        Ok(Box::pin(snapshots))
    }
    async fn replace(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        value: Value,
    ) -> Result<SettingsSnapshot> {
        validate_namespace(namespace)?;
        validate_section(&value)?;
        self.call(
            Operation::Replace,
            namespace,
            Some(expected),
            &Replace {
                namespace: namespace.into(),
                expected: expected.clone(),
                value,
            },
        )
        .await
    }
    async fn set_fields(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        parent: Option<&str>,
        fields: serde_json::Map<String, Value>,
    ) -> Result<SettingsSnapshot> {
        validate_namespace(namespace)?;
        validate_section(&fields)?;
        self.call(
            Operation::SetFields,
            namespace,
            Some(expected),
            &SetFields {
                namespace: namespace.into(),
                expected: expected.clone(),
                parent: parent.map(str::to_owned),
                fields,
            },
        )
        .await
    }
    async fn reset_field(
        &self,
        namespace: &str,
        expected: &SettingsVersion,
        field: &str,
    ) -> Result<SettingsSnapshot> {
        validate_namespace(namespace)?;
        self.call(
            Operation::ResetField,
            namespace,
            Some(expected),
            &ResetField {
                namespace: namespace.into(),
                expected: expected.clone(),
                field: field.into(),
            },
        )
        .await
    }
    async fn clear(&self, namespace: &str, expected: &SettingsVersion) -> Result<SettingsSnapshot> {
        validate_namespace(namespace)?;
        self.call(
            Operation::Clear,
            namespace,
            Some(expected),
            &Clear {
                namespace: namespace.into(),
                expected: expected.clone(),
            },
        )
        .await
    }
}

/// Ordinary client plugin granting namespace projection without raw-document access.
#[derive(Clone, Debug, Default)]
pub struct SettingsClientFactory;
#[async_trait]
impl PluginFactory for SettingsClientFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(crate::prepare(config)?.requiring_local::<ApiClientContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let client = SettingsClient::new(plan.local::<ApiClientContract>()?);
        let supply = plan
            .context()
            .provide_local::<SettingsAccessContract>(Arc::new(client))?;
        plan.defer(
            "withdraw Settings client",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}
