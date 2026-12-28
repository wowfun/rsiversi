use rsi_api_protocol::{
    ApiError, OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding,
};
use rsi_settings_protocol::{SettingsError, SettingsVersion};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug)]
/// Owner-defined operations for explicit capability discovery.
pub enum Operation {
    /// List operation.
    List,
    /// Describe operation.
    Describe,
    /// Read operation.
    Read,
    /// Observe the active namespace registration.
    Observe,
    /// Replace operation.
    Replace,
    /// Set individual top-level fields.
    SetFields,
    /// Restore inheritance for the named user overrides.
    ResetFields,
    /// Clear operation.
    Clear,
}
impl Operation {
    /// All operation identities owned by this protocol.
    pub const ALL: [Self; 8] = [
        Self::List,
        Self::Describe,
        Self::Read,
        Self::Observe,
        Self::Replace,
        Self::SetFields,
        Self::ResetFields,
        Self::Clear,
    ];
    /// Local request and response policy for this operation.
    ///
    /// # Panics
    /// Panics if a built-in operation identity is invalid.
    pub fn spec(self) -> OperationSpec {
        let (name, effect) = match self {
            Self::List => ("list", OperationEffect::Read),
            Self::Describe => ("describe", OperationEffect::Read),
            Self::Read => ("read", OperationEffect::Read),
            Self::Observe => ("observe", OperationEffect::Read),
            Self::Replace => ("replace", OperationEffect::Mutation),
            Self::SetFields => ("set_fields", OperationEffect::Mutation),
            Self::ResetFields => ("reset_fields", OperationEffect::Mutation),
            Self::Clear => ("clear", OperationEffect::Mutation),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "settings",
                name,
                match self {
                    Self::Describe => 3,
                    Self::SetFields => 2,
                    _ => 1,
                },
            )
            .expect("constant operation"),
            class: if matches!(self, Self::Observe) {
                OperationClass::Subscription
            } else {
                OperationClass::Data
            },
            effect,
            access: if effect == OperationEffect::Mutation {
                rsi_api_protocol::OperationAccess::Credential
            } else {
                rsi_api_protocol::OperationAccess::Authenticated
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: if matches!(self, Self::Replace | Self::SetFields) {
                8 * 1024 * 1024
            } else {
                1024
            },
            maximum_response_bytes: 8 * 1024 * 1024,
        }
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    pub after: Option<String>,
    pub limit: usize,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Read {
    pub namespace: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replace {
    pub namespace: String,
    pub expected: SettingsVersion,
    pub value: Value,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetFields {
    pub namespace: String,
    pub expected: SettingsVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub fields: serde_json::Map<String, Value>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResetFields {
    pub namespace: String,
    pub expected: SettingsVersion,
    pub fields: Vec<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Clear {
    pub namespace: String,
    pub expected: SettingsVersion,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Failure {
    Unsupported,
    UnknownNamespace,
    InvalidInput,
    StaleRegistration,
    Conflict { expected: u64, actual: u64 },
    ConcurrentDocumentChange,
    ReadOnly,
    Corrupt,
    RecoveryRequired,
}
pub(crate) fn result<T>(
    result: rsi_settings_protocol::Result<T>,
) -> rsi_api_protocol::Result<std::result::Result<T, Failure>> {
    match result {
        Ok(snapshot) => Ok(Ok(snapshot)),
        Err(error) => failure(error).map(Err),
    }
}

pub(crate) fn failure(error: SettingsError) -> rsi_api_protocol::Result<Failure> {
    Ok(match error {
        SettingsError::Api(error) => return Err(error),
        SettingsError::Unsupported(_) => Failure::Unsupported,
        SettingsError::UnknownNamespace(_) => Failure::UnknownNamespace,
        SettingsError::InvalidInput(_) => Failure::InvalidInput,
        SettingsError::StaleRegistration(_) => Failure::StaleRegistration,
        SettingsError::Conflict { expected, actual } => Failure::Conflict { expected, actual },
        SettingsError::ConcurrentDocumentChange => Failure::ConcurrentDocumentChange,
        SettingsError::ReadOnly => Failure::ReadOnly,
        SettingsError::Corrupt(_) => Failure::Corrupt,
        SettingsError::RecoveryRequired(_) => Failure::RecoveryRequired,
        SettingsError::OutcomeUnknown(_) => return Err(ApiError::OutcomeUnknown),
        SettingsError::Io(_) => {
            return Err(ApiError::Unavailable);
        }
        SettingsError::DuplicateNamespace(_) => {
            return Err(ApiError::Backend(
                "settings provider or commit task failed".into(),
            ));
        }
    })
}
impl Failure {
    pub fn into_error(self, namespace: &str, version: Option<&SettingsVersion>) -> SettingsError {
        match self {
            Self::Unsupported => SettingsError::Unsupported("remote provider capability".into()),
            Self::UnknownNamespace => SettingsError::UnknownNamespace(namespace.into()),
            Self::InvalidInput => {
                SettingsError::InvalidInput("remote namespace rejected input".into())
            }
            Self::StaleRegistration => SettingsError::StaleRegistration(namespace.into()),
            Self::Conflict { expected, actual }
                if version
                    .is_some_and(|version| expected == version.revision && expected != actual) =>
            {
                SettingsError::Conflict { expected, actual }
            }
            Self::Conflict { .. } => SettingsError::Api(if version.is_some() {
                ApiError::OutcomeUnknown
            } else {
                ApiError::Invalid("invalid Settings conflict response".into())
            }),
            Self::ConcurrentDocumentChange => SettingsError::ConcurrentDocumentChange,
            Self::ReadOnly => SettingsError::ReadOnly,
            Self::Corrupt => SettingsError::Corrupt("remote settings document is invalid".into()),
            Self::RecoveryRequired => SettingsError::RecoveryRequired(namespace.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_writes_retain_the_device_behind_the_cookie() {
        for operation in [
            Operation::Replace,
            Operation::SetFields,
            Operation::ResetFields,
            Operation::Clear,
        ] {
            assert_eq!(
                operation.spec().access,
                rsi_api_protocol::OperationAccess::Credential
            );
        }
    }

    #[test]
    fn publication_uncertainty_and_recovery_remain_distinct_on_the_wire() {
        assert!(matches!(
            result::<()>(Err(SettingsError::OutcomeUnknown("private detail".into()))),
            Err(ApiError::OutcomeUnknown)
        ));
        assert!(matches!(
            result::<()>(Err(SettingsError::Io("private detail".into()))),
            Err(ApiError::Unavailable)
        ));
        let failure = result::<()>(Err(SettingsError::RecoveryRequired("target".into())))
            .unwrap()
            .unwrap_err();
        let encoded = serde_json::to_value(failure).unwrap();
        assert_eq!(encoded, serde_json::json!({"code":"recovery_required"}));
        let decoded: Failure = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            decoded.into_error("target", None),
            SettingsError::RecoveryRequired("target".into())
        );
    }

    #[test]
    fn unsupported_capability_is_distinct_from_invalid_input_and_redacts_provider_text() {
        let failure = result::<()>(Err(SettingsError::Unsupported(
            "private provider detail".into(),
        )))
        .unwrap()
        .unwrap_err();
        let encoded = serde_json::to_value(failure).unwrap();
        assert_eq!(encoded, serde_json::json!({"code": "unsupported"}));
        let decoded: Failure = serde_json::from_value(encoded).unwrap();
        assert!(matches!(
            decoded.into_error("test", None),
            SettingsError::Unsupported(_)
        ));
        let invalid = result::<()>(Err(SettingsError::InvalidInput("bad request".into())))
            .unwrap()
            .unwrap_err();
        assert_eq!(
            serde_json::to_value(invalid).unwrap(),
            serde_json::json!({"code": "invalid_input"})
        );
    }
}
