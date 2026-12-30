use rsi_api_protocol::{
    ApiError, OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding,
};
use rsi_workspace_protocol::{WorkspaceCursor, WorkspaceError, WorkspaceId};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug)]
/// Owner-defined operations for explicit capability discovery.
pub enum Operation {
    /// Get operation.
    Get,
    /// Find the current registration by complete coordinate key.
    Find,
    /// List operation.
    List,
    /// Follow caller-visible registrations and display order.
    Observe,
    /// Workspace ordering seed.
    OrderSeed,
    /// Shared Host display order.
    DisplayOrder,
    /// Move one registration within the Host display order.
    InsertBefore,
    /// Register operation.
    Register,
    /// Edit the name, folders or both.
    Update,
    /// Read folder availability without a mutation.
    CheckFolders,
    /// Status operation.
    Status,
    /// Delete operation.
    Delete,
}
impl Operation {
    /// All operation identities owned by this protocol.
    pub const ALL: [Self; 12] = [
        Self::Get,
        Self::Find,
        Self::List,
        Self::Observe,
        Self::OrderSeed,
        Self::DisplayOrder,
        Self::InsertBefore,
        Self::Register,
        Self::Update,
        Self::CheckFolders,
        Self::Status,
        Self::Delete,
    ];
    /// Local request and response policy for this operation.
    ///
    /// # Panics
    /// Panics if a built-in operation identity is invalid.
    pub fn spec(self) -> OperationSpec {
        let (name, effect) = match self {
            Self::Get => ("get", OperationEffect::Read),
            Self::Find => ("find", OperationEffect::Read),
            Self::List => ("list", OperationEffect::Read),
            Self::Observe => ("observe", OperationEffect::Read),
            Self::OrderSeed => ("order_seed", OperationEffect::Read),
            Self::DisplayOrder => ("display_order", OperationEffect::Read),
            Self::InsertBefore => ("insert_before", OperationEffect::Mutation),
            Self::Register => ("register", OperationEffect::Mutation),
            Self::Update => ("update", OperationEffect::Mutation),
            Self::CheckFolders => ("check-folders", OperationEffect::Read),
            Self::Status => ("status", OperationEffect::Read),
            Self::Delete => ("delete", OperationEffect::Mutation),
        };
        let observe = matches!(self, Self::Observe);
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("workspace", name, if observe { 1 } else { 7 })
                .expect("constant operation"),
            class: if observe {
                OperationClass::Subscription
            } else {
                OperationClass::Data
            },
            effect,
            access: rsi_api_protocol::OperationAccess::Authenticated,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: if matches!(self, Self::Update) {
                4 * 1024 * 1024
            } else if matches!(self, Self::CheckFolders) {
                2 * 1024 * 1024
            } else if matches!(self, Self::Register) {
                256 * 1024
            } else if matches!(self, Self::InsertBefore) {
                256
            } else {
                128
            },
            maximum_response_bytes: if matches!(self, Self::List | Self::Observe) {
                32 * 1024 * 1024
            } else if matches!(
                self,
                Self::DisplayOrder
                    | Self::InsertBefore
                    | Self::Register
                    | Self::Get
                    | Self::Find
                    | Self::Update
                    | Self::CheckFolders
            ) {
                2 * 1024 * 1024
            } else if matches!(self, Self::OrderSeed) {
                128 * 1024 + 64
            } else {
                128 * 1024
            },
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindRequest {
    pub key: rsi_workspace_protocol::WorkspaceKey,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdRequest {
    pub id: WorkspaceId,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListRequest {
    pub after: Option<WorkspaceCursor>,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_order: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterRequest {
    pub location: rsi_workspace_protocol::ExecutionLocation,
    pub path: PathBuf,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "accepted_paths"
    )]
    pub accepted_installation_paths: Vec<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateRequest {
    pub id: WorkspaceId,
    pub name: Option<rsi_workspace_protocol::WorkspaceName>,
    pub folders: Option<Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "accepted_paths"
    )]
    pub accepted_installation_paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckFoldersRequest {
    pub id: WorkspaceId,
    pub folders: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InsertBeforeRequest {
    pub id: WorkspaceId,
    pub before: Option<WorkspaceId>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Failure {
    Capacity,
    ShuttingDown,
    InvalidInput,
    InstallationDirectory { paths: Vec<String> },
    Unknown { id: WorkspaceId },
    Corrupt,
}
pub(crate) fn result<T>(
    result: rsi_workspace_protocol::Result<T>,
) -> rsi_api_protocol::Result<std::result::Result<T, Failure>> {
    Ok(match result {
        Ok(value) => Ok(value),
        Err(error) => Err(match error {
            WorkspaceError::InstallationDirectory { paths } => {
                Failure::InstallationDirectory { paths }
            }
            WorkspaceError::Capacity => Failure::Capacity,
            WorkspaceError::ShuttingDown => Failure::ShuttingDown,
            WorkspaceError::InvalidInput(_) => Failure::InvalidInput,
            WorkspaceError::Unknown(id) => Failure::Unknown { id },
            WorkspaceError::Corrupt(_) => Failure::Corrupt,
            WorkspaceError::Storage(_) => {
                return Err(ApiError::Backend(
                    "workspace storage or commit task failed".into(),
                ));
            }
            WorkspaceError::Api(error) => return Err(error),
        }),
    })
}
impl From<Failure> for WorkspaceError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::InstallationDirectory { paths } => {
                if valid_installation_paths(&paths) {
                    Self::InstallationDirectory { paths }
                } else {
                    Self::Corrupt("invalid installation folder selection".into())
                }
            }
            Failure::Capacity => Self::Capacity,
            Failure::ShuttingDown => Self::ShuttingDown,
            Failure::InvalidInput => Self::InvalidInput("remote workspace rejected input".into()),
            Failure::Unknown { id } => Self::Unknown(id),
            Failure::Corrupt => Self::Corrupt("remote workspace state is invalid".into()),
        }
    }
}
pub(crate) fn invalid_record(_: WorkspaceError) -> WorkspaceError {
    WorkspaceError::Api(ApiError::OutcomeUnknown)
}

fn accepted_paths<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
    let paths = Vec::deserialize(de)?;
    if valid_installation_paths(&paths) {
        Ok(paths)
    } else {
        Err(serde::de::Error::custom(
            "invalid installation folder selection",
        ))
    }
}

pub(crate) fn valid_installation_paths(paths: &[String]) -> bool {
    paths.len() <= rsi_workspace_protocol::MAXIMUM_WORKSPACE_FOLDERS
        && paths
            .iter()
            .all(|p| rsi_workspace_protocol::validate_workspace_path(p.as_ref()).is_ok())
}
