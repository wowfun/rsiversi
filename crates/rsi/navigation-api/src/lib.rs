//! Typed bounded navigation over durable Session truth.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use rsi_agent_session_protocol::SessionId;
pub use rsi_agent_store_protocol::StoreActivityCursor as ActivityCursor;
use rsi_api_protocol::{
    ApiClient, ApiError, HostEpoch, OperationAccess, OperationClass, OperationEffect, OperationId,
    OperationSpec, RequestEncoding, Result, call_json,
};
use rsi_workspace_protocol::WorkspaceId;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
/// Current-owner attention and explicit reading-position operations.
pub mod attention;
mod order;
mod validation;
pub use order::{
    OrderGroup, OrderMember, OrderMembership, OrderScope, OrderSeed, SummaryPage, SummaryRequest,
};

/// Caller-chosen identity for an exact root and its Agent tree.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteSessionRequest {
    /// Reused for status after a lost reply.
    pub operation_id: rsi_agent_store_protocol::MaintenanceOperationId,
    /// Published root.
    pub session: SessionId,
}
/// Safe-to-display refusal categories without unauthorized child identities.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteRefusal {
    /// An owner or unsettled activity prevented admission.
    Busy,
    /// The root is unavailable to this caller.
    Unavailable,
}
/// Status of an idempotent tree deletion.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeleteSessionStatus {
    /// No live operation or durable admission.
    NotAdmitted,
    /// Nothing was tombstoned.
    ConfirmedRefusal {
        /// Public reason.
        reason: DeleteRefusal,
    },
    /// Accepted by the Host and awaiting settlement.
    InProgress,
    /// Durable retirement committed. Physical or product cleanup remains.
    RetiredCleanupPending,
    /// All required cleanup has settled.
    Completed,
}

/// Host-owned title, archive and pin state.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SessionMetadata {
    /// Saved title on writes. Directory reads can supply the first-prompt display title.
    pub title: Option<String>,
    /// Whether normal navigation hides this Session.
    pub archived: bool,
    /// Pinned independently of recent-page depth; absent in legacy durable records.
    #[serde(default)]
    pub pinned: bool,
}
impl SessionMetadata {
    /// Validates the complete external or durable metadata record.
    pub fn validate(&self) -> Result<()> {
        if self.archived && self.pinned {
            return Err(ApiError::Invalid(
                "archived sessions cannot be pinned".into(),
            ));
        }
        if let Some(title) = &self.title {
            validate_title(title)?;
        }
        Ok(())
    }
}

/// Checks a title before it becomes durable navigation metadata.
pub fn validate_title(title: &str) -> Result<()> {
    if title.is_empty() || title.len() > 256 || title.chars().any(char::is_control) {
        return Err(ApiError::Invalid(
            "Session title must be 1..=256 bytes without control characters".into(),
        ));
    }
    Ok(())
}
/// Explicit workspace partition for navigation queries.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceFilter {
    /// Every Header regardless of registration.
    #[default]
    All,
    /// One registered canonical workspace.
    Registered {
        /// Exact registration identity.
        id: WorkspaceId,
    },
    /// Headers whose canonical directory has no registration.
    Unregistered,
}
impl WorkspaceFilter {
    /// Matches the registration derived by the Host without changing it.
    pub fn matches(&self, workspace: Option<&WorkspaceId>) -> bool {
        match self {
            Self::All => true,
            Self::Registered { id } => workspace == Some(id),
            Self::Unregistered => workspace.is_none(),
        }
    }
}
/// Exact query identity retained by continuation cursors.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationFilter {
    /// Case-insensitive title, path or `SessionId` substring, at most 128 bytes.
    pub query: String,
    /// Some(false) selects active, Some(true) archived, and None both.
    pub archived: Option<bool>,
    /// Exact registered, unregistered or all-workspace partition.
    pub workspace: WorkspaceFilter,
}
impl Default for NavigationFilter {
    fn default() -> Self {
        Self {
            query: String::new(),
            archived: Some(false),
            workspace: WorkspaceFilter::default(),
        }
    }
}
impl NavigationFilter {
    /// Whether one record belongs to this archive selection.
    pub fn matches_archive(&self, archived: bool) -> bool {
        self.archived.is_none_or(|selected| selected == archived)
    }
    /// Validates bounded query input before any scan.
    pub fn validate(&self) -> Result<()> {
        if self.query.encode_utf16().nth(500).is_some() || self.query.chars().any(char::is_control)
        {
            return Err(ApiError::Invalid(
                "navigation query exceeds 500 UTF-16 code units or contains controls".into(),
            ));
        }
        Ok(())
    }
}
/// Exclusive continuation after the last scanned row, independent of matches.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationCursor {
    /// Exact filter that produced this continuation.
    pub filter: NavigationFilter,
    /// Current Host generation.
    pub host_epoch: HostEpoch,
    /// Exact metadata revision.
    pub metadata_revision: String,
    /// Opaque caller-bound random scan token, 32 lowercase hexadecimal characters (16 bytes).
    pub token: String,
    /// Last visible result across these pages; never a skipped source coordinate.
    pub after: Option<ActivityCursor>,
}
/// One navigation result derived from durable Header and optional metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationEntry {
    /// The first Turn has yet to start, including inherited history.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blank: bool,
    /// Durable Session identity.
    pub session: SessionId,
    /// Exact creation timestamp encoded as decimal text.
    pub created_at_ms: String,
    /// Exact activity timestamp encoded as decimal text.
    pub last_activity_ms: String,
    /// Immutable execution machine; never permission to use it.
    pub location: rsi_agent_session_protocol::ExecutionLocation,
    /// Immutable canonical target path.
    pub path: String,
    /// Latest recorded local working directory, independent of workspace membership.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    /// Exact registered workspace, or absent for unregistered historical roots.
    pub workspace: Option<WorkspaceId>,
    /// Earliest armed task visible to the Host owner.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule: Option<rsi_session_protocol::ScheduleMark>,
    /// Host-owned navigation metadata.
    pub metadata: SessionMetadata,
}
/// Bounded query result, including empty continuations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationPage {
    /// Whether this caller may archive, restore and stop work during archive.
    pub can_archive: bool,
    /// Metadata revision used by this page and later explicit edits.
    pub metadata_revision: String,
    /// Newest activity key in the selected coordinate scope at this read.
    pub newest: Option<ActivityCursor>,
    /// All matching pins on the first page, available in pin order then missing IDs descending.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<PinnedEntry>,
    /// Ordinary matches in descending activity order, up to the requested limit.
    pub entries: Vec<NavigationEntry>,
    /// Actual scanned row count, at most 256.
    pub scanned: u16,
    /// Exclusive continuation when more rows remain.
    pub next: Option<NavigationCursor>,
}
/// A pinned record remains removable when its durable Header has disappeared.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum PinnedEntry {
    /// Indexed durable identity and its metadata.
    Available {
        /// Complete navigation row.
        entry: NavigationEntry,
    },
    /// Stale pin, shown only by all-workspace queries because its path is unknown.
    Missing {
        /// Exact retained identity.
        session: SessionId,
        /// Complete metadata for explicit unpinning.
        metadata: SessionMetadata,
    },
}
/// Changes one Session's archive membership, preserving its current title.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveAction {
    /// Archive an idle Session, or report its active work.
    Archive,
    /// Archive and stop work after user confirmation.
    StopAndArchive,
    /// Restore the Session to active navigation.
    Restore,
}
/// One identity-bound archive action.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveRequest {
    /// Exact Session selected by the owner.
    pub session: SessionId,
    /// Intended change.
    pub action: ArchiveAction,
}
/// A running job or subagent presented for archive confirmation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ArchiveItem {
    /// Stable activity identity.
    pub id: String,
    /// Display name.
    pub label: String,
}
/// Activity that would stop when the owner confirms an archive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArchiveActivity {
    /// Session work in progress.
    Turn,
    /// Owned subagents.
    Subagent {
        /// Running subagents.
        items: Vec<ArchiveItem>,
    },
    /// Active reminders retained until the Session is restored.
    Schedule {
        /// Reminders waiting on the destination.
        items: Vec<ArchiveItem>,
    },
    /// Running jobs.
    Job {
        /// Running jobs.
        items: Vec<ArchiveItem>,
    },
}
/// Exact metadata mutation receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataReceipt {
    /// New global metadata revision.
    pub revision: String,
    /// Session whose navigation was edited.
    pub session: SessionId,
    /// Complete resulting metadata.
    pub metadata: SessionMetadata,
}
/// An applied metadata edit or the work awaiting archive confirmation.
pub type MetadataEditResult = std::result::Result<MetadataReceipt, Vec<ArchiveActivity>>;

/// Changes the title displayed by one conversation editor.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameRequest {
    /// Session whose visible title was edited.
    pub session: SessionId,
    /// Title shown when the editor opened, including any first-prompt fallback.
    pub expected_title: Option<String>,
    /// Requested user title.
    pub title: String,
}

/// Outcome after comparing the current title under the navigation writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameOutcome {
    /// The requested title is current.
    Applied,
    /// Another title is current. The draft can be reviewed.
    Conflict,
}

/// Changes only the selected Session's pin.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinRequest {
    /// Exact Session to edit.
    pub session: SessionId,
    /// Desired pin membership.
    pub pinned: bool,
}

/// Outcome of an authenticated pin request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinOutcome {
    /// The desired pin state is durable.
    Applied,
    /// The Session is unavailable.
    Unknown,
    /// An archived Session cannot be pinned.
    Archived,
}

/// Moves one durable Session inside its shared registered Workspace account.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReorderSessionRequest {
    /// Registered Workspace account owning the Sessions.
    pub workspace: WorkspaceId,
    /// Session to move.
    pub session: SessionId,
    /// Anchor in the same pin and archive partition, or `None` to move it to the end.
    pub before: Option<SessionId>,
}

/// Outcome of a shared Workspace Session reorder request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReorderSessionOutcome {
    /// The order is durable, including an unchanged move.
    Applied,
    /// The selected Workspace is not registered.
    UnknownWorkspace,
    /// The Session or anchor does not belong to this account and partition.
    InvalidMember,
}

/// Bulk-archives all active unarchived Sessions enrolled in one registered Workspace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveWorkspaceRequest {
    /// Registered Workspace to bulk-archive.
    pub workspace: WorkspaceId,
    /// When true, commit the archive and stop any active work after confirmation.
    #[serde(default)]
    pub stop_activity: bool,
}

/// Atomic bulk workspace archive confirmation receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveWorkspaceReceipt {
    /// Resulting global navigation metadata revision.
    pub revision: String,
    /// Number of newly archived Sessions committed by this operation.
    pub archived_count: u32,
}

/// Active work on one Workspace member blocking an unconfirmed bulk archive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveWorkspaceConflict {
    /// Active Session in the Workspace.
    pub session: SessionId,
    /// Active work items running on that Session.
    pub activity: Vec<ArchiveActivity>,
}

/// Either an applied workspace archive receipt or active work awaiting confirmation.
pub type ArchiveWorkspaceResult =
    std::result::Result<ArchiveWorkspaceReceipt, Vec<ArchiveWorkspaceConflict>>;

/// A replacement active first page emitted by `navigation/observe/2`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationObserveFrame {
    /// Current Host generation.
    pub host_epoch: HostEpoch,
    /// Current authorized rows and pins, including the cursor for older rows.
    pub page: NavigationPage,
}

/// Canonical exact revision parser shared by the endpoint owner and client.
pub fn revision(text: &str) -> Result<u64> {
    rsi_api_protocol::parse_decimal_u64(text)
        .ok_or_else(|| ApiError::Invalid("invalid navigation revision".into()))
}
/// Closed navigation wire operations.
#[derive(Clone, Copy, Debug)]
pub enum NavigationOperation {
    /// Read one bounded filtered page.
    Query,
    /// Read complete bounded manual-order membership.
    OrderSeed,
    /// Read exact device-ordered summary identities.
    Summaries,
    /// Replace one title/archive record against the global revision.
    Replace,
    /// Rename a Session against its displayed title.
    Rename,
    /// Apply an archive action to one Session's current metadata.
    Archive,
    /// Permanently retire one complete Agent tree.
    DeleteSession,
    /// Look up a request without replaying it.
    DeleteSessionStatus,
    /// Bulk-archive all active Sessions enrolled in a registered Workspace.
    ArchiveWorkspace,
    /// Apply a pin intent while retaining the other metadata.
    Pin,
    /// Reorder a Session within its shared registered Workspace account.
    ReorderSession,
    /// Observe the first active page and its coalesced replacements.
    Observe,
}
impl NavigationOperation {
    /// Exact authenticated operation descriptor.
    ///
    /// # Panics
    /// Panics if the static operation identities are invalid.
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "navigation",
                match self {
                    Self::Query => "query",
                    Self::OrderSeed => "order_seed",
                    Self::Summaries => "summaries",
                    Self::Replace => "replace",
                    Self::Rename => "rename",
                    Self::Archive => "archive",
                    Self::DeleteSession => "delete-session",
                    Self::DeleteSessionStatus => "delete-session-status",
                    Self::ArchiveWorkspace => "archive-workspace",
                    Self::Pin => "pin",
                    Self::ReorderSession => "reorder-session",
                    Self::Observe => "observe",
                },
                match self {
                    Self::Query | Self::Summaries => 6,
                    Self::DeleteSession
                    | Self::DeleteSessionStatus
                    | Self::Archive
                    | Self::ArchiveWorkspace
                    | Self::Pin
                    | Self::Rename
                    | Self::ReorderSession => 1,
                    Self::Observe => 2,
                    Self::OrderSeed | Self::Replace => 4,
                },
            )
            .expect("static navigation operation"),
            access: if matches!(
                self,
                Self::Archive
                    | Self::ArchiveWorkspace
                    | Self::DeleteSession
                    | Self::DeleteSessionStatus
            ) {
                OperationAccess::Credential
            } else {
                OperationAccess::Authenticated
            },
            class: if matches!(self, Self::Observe) {
                OperationClass::Subscription
            } else {
                OperationClass::Data
            },
            effect: match self {
                Self::Query
                | Self::OrderSeed
                | Self::Summaries
                | Self::DeleteSessionStatus
                | Self::Observe => OperationEffect::Read,
                Self::DeleteSession
                | Self::Replace
                | Self::Rename
                | Self::Archive
                | Self::ArchiveWorkspace
                | Self::Pin
                | Self::ReorderSession => OperationEffect::Mutation,
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: match self {
                Self::Observe => 16,
                Self::DeleteSession | Self::DeleteSessionStatus => 4096,
                Self::Query
                | Self::Replace
                | Self::Rename
                | Self::Archive
                | Self::ArchiveWorkspace
                | Self::Pin
                | Self::ReorderSession => 4096,
                Self::Summaries => 32 * 1024,
                Self::OrderSeed => 128 * 1024,
            },
            maximum_response_bytes: match self {
                Self::DeleteSession
                | Self::DeleteSessionStatus
                | Self::Pin
                | Self::Rename
                | Self::ReorderSession => 128,
                // Two 16 KiB paths per row, including JSON control escapes.
                Self::Query | Self::Observe => rsi_api_protocol::MAXIMUM_API_BYTES, // 256 rows + 64 pins
                Self::Summaries => 13 * 1024 * 1024,
                _ => 2 * 1024 * 1024,
            },
        }
    }
}
#[derive(Serialize, Deserialize)]
enum Never {}
/// Client that preserves query continuation and never replays uncertain edits.
#[derive(Clone, Debug)]
pub struct NavigationClient {
    api: Arc<dyn ApiClient>,
}
impl NavigationClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    /// Reads one page (up to 64 matches), validating remote bounds and continuation identity.
    pub async fn query(
        &self,
        filter: NavigationFilter,
        after: Option<NavigationCursor>,
    ) -> Result<NavigationPage> {
        self.query_with_limit(filter, after, None).await
    }
    /// Reads one page with an optional match limit (`1..=256`, default 64).
    pub async fn query_with_limit(
        &self,
        filter: NavigationFilter,
        after: Option<NavigationCursor>,
        limit: Option<u16>,
    ) -> Result<NavigationPage> {
        #[derive(Serialize)]
        struct Query<'a> {
            filter: &'a NavigationFilter,
            after: &'a Option<NavigationCursor>,
            #[serde(skip_serializing_if = "Option::is_none")]
            limit: Option<u16>,
        }
        let max_entries = usize::from(limit.unwrap_or(64));
        if max_entries == 0 || max_entries > 256 {
            return Err(ApiError::Invalid(
                "navigation page limit must be 1..=256".into(),
            ));
        }
        filter.validate()?;
        let page = match call_json::<_, NavigationPage, Never>(
            self.api.as_ref(),
            &NavigationOperation::Query.spec(),
            &Query {
                filter: &filter,
                after: &after,
                limit,
            },
        )
        .await?
        {
            Ok(value) => value,
            Err(never) => match never {},
        };
        validation::page_with_limit(
            &page,
            &filter,
            after.as_ref(),
            &self.api.description().host_epoch,
            max_entries,
        )?;
        Ok(page)
    }
    /// Submit one deletion without retrying an uncertain mutation.
    pub async fn delete_session(
        &self,
        request: &DeleteSessionRequest,
    ) -> Result<DeleteSessionStatus> {
        self.deletion(NavigationOperation::DeleteSession, request)
            .await
    }
    /// Resolve a lost reply using the same identity.
    pub async fn delete_session_status(
        &self,
        request: &DeleteSessionRequest,
    ) -> Result<DeleteSessionStatus> {
        self.deletion(NavigationOperation::DeleteSessionStatus, request)
            .await
    }
    async fn deletion(
        &self,
        op: NavigationOperation,
        request: &DeleteSessionRequest,
    ) -> Result<DeleteSessionStatus> {
        match call_json::<_, DeleteSessionStatus, Never>(self.api.as_ref(), &op.spec(), request)
            .await?
        {
            Ok(status) => Ok(status),
            Err(never) => match never {},
        }
    }
    /// Applies a field-specific archive action without reading or replacing another device's title.
    pub async fn archive(&self, request: &ArchiveRequest) -> Result<MetadataEditResult> {
        let result = call_json::<_, MetadataReceipt, Vec<ArchiveActivity>>(
            self.api.as_ref(),
            &NavigationOperation::Archive.spec(),
            request,
        )
        .await?;
        match &result {
            Ok(receipt)
                if receipt.session == request.session
                    && receipt.metadata.archived == (request.action != ArchiveAction::Restore)
                    && receipt.metadata.validate().is_ok()
                    && revision(&receipt.revision).is_ok() =>
            {
                Ok(result)
            }
            Err(activity) if !activity.is_empty() && request.action == ArchiveAction::Archive => {
                Ok(result)
            }
            _ => Err(ApiError::OutcomeUnknown),
        }
    }
    /// Changes pin membership without replacing other metadata.
    pub async fn set_pin(&self, session: SessionId, pinned: bool) -> Result<PinOutcome> {
        match call_json::<_, PinOutcome, Never>(
            self.api.as_ref(),
            &NavigationOperation::Pin.spec(),
            &PinRequest { session, pinned },
        )
        .await?
        {
            Ok(outcome) => Ok(outcome),
            Err(never) => match never {},
        }
    }

    /// Edits title/archive metadata once against the observed global revision.
    pub async fn replace(
        &self,
        session: SessionId,
        expected_revision: &str,
        mut metadata: SessionMetadata,
        stop_activity: bool,
    ) -> Result<MetadataEditResult> {
        #[derive(Serialize)]
        struct Replace<'a> {
            session: &'a SessionId,
            expected_revision: &'a str,
            metadata: &'a SessionMetadata,
            stop_activity: bool,
        }
        if metadata.archived {
            metadata.pinned = false;
        }
        metadata.validate()?;
        let next = revision(expected_revision)?
            .checked_add(1)
            .ok_or_else(|| ApiError::Invalid("navigation revision exhausted".into()))?;
        let receipt = match call_json::<_, MetadataReceipt, Vec<ArchiveActivity>>(
            self.api.as_ref(),
            &NavigationOperation::Replace.spec(),
            &Replace {
                session: &session,
                expected_revision,
                metadata: &metadata,
                stop_activity,
            },
        )
        .await?
        {
            Ok(value) => value,
            Err(activity) if metadata.archived && !stop_activity && !activity.is_empty() => {
                return Ok(Err(activity));
            }
            Err(_) => return Err(ApiError::OutcomeUnknown),
        };
        if receipt.revision != next.to_string()
            || receipt.session != session
            || receipt.metadata != metadata
        {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(Ok(receipt))
    }
    /// Moves a durable Session inside its shared registered Workspace account.
    pub async fn reorder_session(
        &self,
        request: ReorderSessionRequest,
    ) -> Result<ReorderSessionOutcome> {
        match call_json::<_, ReorderSessionOutcome, Never>(
            self.api.as_ref(),
            &NavigationOperation::ReorderSession.spec(),
            &request,
        )
        .await?
        {
            Ok(outcome) => Ok(outcome),
            Err(never) => match never {},
        }
    }
    /// Bulk-archives all active unarchived Sessions in one registered Workspace.
    pub async fn archive_workspace(
        &self,
        request: ArchiveWorkspaceRequest,
    ) -> Result<ArchiveWorkspaceResult> {
        let result = call_json::<_, ArchiveWorkspaceReceipt, Vec<ArchiveWorkspaceConflict>>(
            self.api.as_ref(),
            &NavigationOperation::ArchiveWorkspace.spec(),
            &request,
        )
        .await?;
        if let Ok(receipt) = &result {
            revision(&receipt.revision)?;
        }
        Ok(result)
    }
}
/// Shared title/path/identity search semantics at both sides of the wire.
pub fn matches_query(query: &str, id: &SessionId, title: Option<&str>, path: Option<&str>) -> bool {
    let contains = |field: &str| {
        (field.len() >= query.len() || !field.is_ascii()) && field.to_lowercase().contains(query)
    };
    query.is_empty()
        || contains(id.as_str())
        || title.is_some_and(contains)
        || path.is_some_and(contains)
}

#[cfg(test)]
mod validation_tests;

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
