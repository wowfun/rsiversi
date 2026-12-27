//! Bounded summaries and diffs of live workspace comparisons.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use rsi_agent_session_protocol::TurnId;
use rsi_api_protocol::{
    ApiClient, ApiError, OperationAccess, OperationClass, OperationEffect, OperationId,
    OperationSpec, RequestEncoding, Result, call_json, measure_json,
};
pub use rsi_conversation::ConversationIdentity;
use rsi_workspace_protocol::WorkspaceKey;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

mod hunk_parser;
pub use hunk_parser::{
    DiffLine, DiffLineKind, DiffStreamEvent, HunkHeader, HunkTruncation, MAXIMUM_DIFF_LINE_BYTES,
    StreamingDiffParser,
};

/// Current source authorization, independent of an interval's opaque ID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Scope {
    /// Coordinate key resolved through the current registry.
    pub workspace: WorkspaceKey,
    /// Exact conversation.
    pub conversation: ConversationIdentity,
}
/// Evidence state; terminal Turn state alone is not Complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum Phase {
    /// Baseline, controlled work or final capture is still pending.
    Pending,
    /// Both captures completed for the declared text-file scope and work settled.
    Complete,
    /// At least one capture or settlement could not be confirmed.
    Partial,
}
/// Stable omission taxonomy without unbounded native error output.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum OmissionKind {
    /// Git metadata cannot identify this workspace.
    NonGit,
    /// Runtime has no original baseline for already started execution.
    RecoveredWithoutBaseline,
    /// A stage did not complete within its deadline.
    Deadline,
    /// Provider or scratch admission was exhausted.
    Capacity,
    /// File/path count or original-byte ceiling was reached.
    Limit,
    /// A path was missing, changed or rejected by no-follow reads.
    Unreadable,
    /// Binary or invalid UTF-8 original excluded from textual comparison.
    Binary,
    /// A Git command or bounded output could not be completed.
    Git,
    /// Controlled Jobs/Tools/finalization have no complete settlement proof.
    Unsettled,
    /// Begin did not finish before effects were allowed to proceed.
    MissingBaseline,
}
/// Counted bounded omission, never a silently complete result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Omission {
    /// Stable cause.
    pub kind: OmissionKind,
    /// Number of known excluded paths or stages, at least one.
    pub count: u32,
}
/// Live comparison metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Summary {
    /// Opaque lowercase-hex interval ID.
    pub id: String,
    /// Independently authorized source.
    pub scope: Scope,
    /// Native Turn, or None for a standalone observed prompt.
    pub turn: Option<TurnId>,
    /// Native claim or observed prompt coordinate, canonical decimal.
    pub execution: String,
    /// Source acceptance cursor, canonical decimal.
    pub accepted_seq: String,
    /// Source live cursor before capture, canonical decimal.
    pub live_seq: String,
    /// Wall-clock start in milliseconds, canonical decimal.
    pub started_ms: String,
    /// End capture time, absent while pending.
    pub finished_ms: Option<String>,
    /// Distinct pending/complete/partial states.
    pub phase: Phase,
    /// Number of changed text files, including renames.
    pub changed_files: u32,
    /// Added lines in the captured interval.
    pub added_lines: u64,
    /// Removed lines in the captured interval.
    pub removed_lines: u64,
    /// Stable counted limitations.
    pub omissions: Vec<Omission>,
}
impl Summary {
    /// Validate a decoded comparison summary.
    pub fn validate(&self) -> Result<()> {
        identity(&self.id)?;
        for value in [
            &self.execution,
            &self.accepted_seq,
            &self.live_seq,
            &self.started_ms,
        ] {
            decimal(value)?;
        }
        if let Some(value) = &self.finished_ms {
            decimal(value)?;
        }
        if matches!(&self.scope.conversation, ConversationIdentity::Native(_))
            != self.turn.is_some()
            || self.execution == "0"
            || self.changed_files > 64
            || self.omissions.len() > 10
            || self.omissions.iter().any(|o| o.count == 0)
            || self
                .omissions
                .windows(2)
                .any(|pair| pair[0].kind >= pair[1].kind)
            || (self.phase == Phase::Complete && !self.omissions.is_empty())
            || (self.phase == Phase::Pending) != self.finished_ms.is_none()
        {
            return Err(invalid("invalid interval summary"));
        }
        Ok(())
    }
}
/// A current-runtime changed file; names are untrusted display data.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileChange {
    /// Relative destination path, or removed path.
    pub path: String,
    /// Relative source when Git detected a rename.
    pub previous_path: Option<String>,
    /// Added lines.
    pub added: u64,
    /// Removed lines.
    pub removed: u64,
}
impl FileChange {
    /// Bounds relative names before Git pathspec construction.
    pub fn validate(&self) -> Result<()> {
        path(&self.path)?;
        if let Some(value) = &self.previous_path {
            path(value)?;
        }
        Ok(())
    }
}

/// Maximum summary count in one comparison list reply.
pub const SUMMARY_PAGE_ROWS: usize = 32;
const FILE_PAGE_ROWS: usize = 64;
const FILE_PAGE_BODY_BYTES: usize = 240 * 1024;

fn check_files(files: &[FileChange]) -> Result<()> {
    if files.len() > FILE_PAGE_ROWS || files.windows(2).any(|pair| pair[0].path >= pair[1].path) {
        return Err(invalid("invalid changed file order or length"));
    }
    for file in files {
        file.validate()?;
    }
    if !file_rows_fit(files) {
        measure_json(&files, 256 * 1024)?;
    }
    Ok(())
}

fn file_rows_fit(files: &[FileChange]) -> bool {
    // A row has less than 128 bytes of keys, punctuation and u64 digits.
    // JSON escapes one input byte into at most six output bytes.
    let names: usize = files
        .iter()
        .map(|file| file.path.len() + file.previous_path.as_ref().map_or(0, String::len))
        .sum();
    files.len() * 128 + names * 6 <= FILE_PAGE_BODY_BYTES
}

/// Returns the next wire page of the owner's validated, sorted changed files.
pub fn changed_file_page(files: &[FileChange]) -> Result<&[FileChange]> {
    let page = &files[..files.len().min(FILE_PAGE_ROWS)];
    if !file_rows_fit(page) {
        let mut bytes = 0;
        for (index, file) in page.iter().enumerate() {
            bytes += measure_json(file, FILE_PAGE_BODY_BYTES)?;
            if bytes > FILE_PAGE_BODY_BYTES {
                return Ok(&page[..index]);
            }
        }
    }
    Ok(page)
}
/// Explicit finite read request.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// The most recently accepted visible comparison for this exact scope.
    Latest {
        /// Current source.
        scope: Scope,
        /// Limit the lookup to this Turn when inspecting its transcript.
        turn: Option<TurnId>,
    },
    /// A changed-file hover preview at a native Turn.
    Preview {
        /// Current source.
        scope: Scope,
        /// Turn that produced the comparison.
        turn: TurnId,
        /// One literal workspace-relative path.
        path: String,
    },
    /// Page available comparisons by interval ID.
    List {
        /// Current source.
        scope: Scope,
        /// Exclusive interval cursor.
        after: Option<String>,
    },
    /// Page changed files from current scratch.
    Files {
        /// Current source.
        scope: Scope,
        /// Exact interval.
        id: String,
        /// First entry.
        offset: usize,
    },
    /// Page one textual comparison.
    Diff {
        /// Current source.
        scope: Scope,
        /// Exact interval.
        id: String,
        /// One path from the interval file list.
        path: String,
        /// UTF-8 byte cursor.
        offset: usize,
    },
}
impl Request {
    /// Borrows the exact authorization scope.
    pub fn scope(&self) -> &Scope {
        match self {
            Self::Latest { scope, .. }
            | Self::Preview { scope, .. }
            | Self::List { scope, .. }
            | Self::Files { scope, .. }
            | Self::Diff { scope, .. } => scope,
        }
    }
    /// Checks all externally supplied bounds before work.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Latest { .. } => {}
            Self::Preview {
                scope, path: value, ..
            } => {
                if !matches!(scope.conversation, ConversationIdentity::Native(_)) {
                    return Err(invalid("a Turn preview requires a native conversation"));
                }
                path(value)?;
            }
            Self::List { after, .. } => {
                if let Some(id) = after {
                    identity(id)?;
                }
            }
            Self::Files { id, offset, .. } => {
                identity(id)?;
                if *offset > 20_000 {
                    return Err(invalid("file cursor exceeds interval bound"));
                }
            }
            Self::Diff {
                id,
                path: value,
                offset,
                ..
            } => {
                identity(id)?;
                path(value)?;
                if *offset > 4 * 1024 * 1024 {
                    return Err(invalid("diff cursor exceeds bound"));
                }
            }
        }
        Ok(())
    }
    /// Registered name selected by the wire request tag.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Latest { .. } => "latest",
            Self::Preview { .. } => "preview",
            Self::List { .. } => "list",
            Self::Files { .. } => "files",
            Self::Diff { .. } => "diff",
        }
    }
    /// Exact advertised operation.
    pub fn spec(&self) -> OperationSpec {
        spec(self.name())
    }
}
/// Bounded response with explicit expiration instead of an empty diff.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    /// Reviews available in the running Host.
    Summaries {
        /// Bounded records.
        items: Vec<Summary>,
        /// Last returned ID when more exist.
        next: Option<String>,
    },
    /// One non-mutating preview. No selected patch means no supplied text.
    Preview {
        /// Original Turn.
        turn: TurnId,
        /// Original literal path.
        path: String,
        /// First page of per-file line counts for the same card.
        files: Vec<FileChange>,
        /// First scalar-aligned patch page, absent for unavailable comparisons.
        text: Option<String>,
    },
    /// Current-runtime file page.
    Files {
        /// Exact interval.
        id: String,
        /// First entry.
        offset: usize,
        /// At most 64 files.
        files: Vec<FileChange>,
        /// More files remain.
        has_more: bool,
    },
    /// Verified current-runtime diff text page.
    Diff {
        /// Exact interval.
        id: String,
        /// Exact chosen path.
        path: String,
        /// Scalar-aligned first byte.
        offset: usize,
        /// Exclusive next cursor.
        next_offset: usize,
        /// More captured text exists.
        has_more: bool,
        /// At most 64 KiB of text.
        text: String,
    },
    /// The requested comparison has expired.
    Expired {
        /// Exact interval.
        id: String,
    },
}
fn invalid(e: impl std::fmt::Display) -> ApiError {
    ApiError::Invalid(e.to_string())
}
/// Validate canonical decimal coordinates without lossy JS numeric decoding.
pub fn decimal(value: &str) -> Result<u64> {
    rsi_api_protocol::parse_decimal_u64(value).ok_or_else(|| invalid("invalid review coordinate"))
}
/// Validate fixed opaque identities.
pub fn identity(value: &str) -> Result<()> {
    if value.len() != 32
        || !value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(invalid("invalid review identity"));
    }
    Ok(())
}
/// Validate a textual relative path before exact literal-path Git use.
pub fn path(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 4096
        || value.as_bytes().contains(&0)
        || value
            .split('/')
            .any(|c| c.is_empty() || matches!(c, "." | ".."))
        || value.contains('\\')
    {
        return Err(invalid("invalid review path"));
    }
    Ok(())
}
fn spec(name: &str) -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("workspace_review", name, if name == "list" { 2 } else { 1 })
            .expect("static review operation"),
        access: OperationAccess::Authenticated,
        class: OperationClass::Data,
        effect: OperationEffect::Read,
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 16384,
        maximum_response_bytes: 1024 * 1024,
    }
}
/// Exact operations negotiated by product clients.
pub fn operations() -> Vec<OperationSpec> {
    ["latest", "list", "files", "diff", "preview"]
        .map(spec)
        .into()
}
#[derive(Serialize, Deserialize)]
enum Never {}
/// Read-only review client; validates response correlation and finite pages.
#[derive(Clone, Debug)]
pub struct Client {
    api: Arc<dyn ApiClient>,
}
impl Client {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    /// Perform one finite read.
    pub async fn call(&self, request: Request) -> Result<Reply> {
        request.validate()?;
        let reply =
            match call_json::<_, Reply, Never>(&*self.api, &request.spec(), &request).await? {
                Ok(value) => value,
                Err(never) => match never {},
            };
        validate_reply(&request, &reply)?;
        Ok(reply)
    }
}
fn check_intervals(
    scope: &Scope,
    after: Option<&str>,
    items: &[Summary],
    next: Option<&str>,
) -> Result<()> {
    if items.len() > SUMMARY_PAGE_ROWS {
        return Err(invalid("too many interval summaries"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for item in items {
        item.validate()?;
        if &item.scope != scope || after == Some(item.id.as_str()) || !seen.insert(&item.id) {
            return Err(invalid("interval scope or order mismatch"));
        }
    }
    if next.is_some_and(|n| Some(n) != items.last().map(|i| i.id.as_str())) {
        return Err(invalid("interval continuation mismatch"));
    }
    Ok(())
}
/// Validates the reply to an admitted request before it enters a UI.
pub fn validate_reply(request: &Request, reply: &Reply) -> Result<()> {
    match (request, reply) {
        (Request::Latest { scope, turn }, Reply::Summaries { items, next }) => {
            if items.len() > 1 || next.is_some() {
                return Err(invalid("latest comparison must be a single finite result"));
            }
            if let Some(item) = items.first() {
                item.validate()?;
                if &item.scope != scope || turn.is_some() && item.turn != *turn {
                    return Err(invalid("comparison scope or turn mismatch"));
                }
            }
        }
        (Request::List { scope, after }, Reply::Summaries { items, next }) => {
            check_intervals(scope, after.as_deref(), items, next.as_deref())?;
        }
        (
            Request::Preview { turn, path, .. },
            Reply::Preview {
                turn: actual,
                path: selected,
                files,
                text,
            },
        ) => {
            if turn != actual
                || path != selected
                || text.as_ref().is_some_and(|text| text.len() > 65_536)
            {
                return Err(invalid("preview target or patch differs"));
            }
            check_files(files)?;
        }
        (
            Request::Files { id, offset, .. },
            Reply::Files {
                id: actual,
                offset: first,
                files,
                has_more,
            },
        ) => {
            if id != actual
                || offset != first
                || offset
                    .checked_add(files.len())
                    .is_none_or(|end| end > 20_000)
                || (*has_more && files.is_empty())
            {
                return Err(invalid("invalid changed-file page"));
            }
            check_files(files)?;
        }
        (
            Request::Diff {
                id, path, offset, ..
            },
            Reply::Diff {
                id: actual,
                path: actual_path,
                offset: first,
                next_offset,
                has_more,
                text,
            },
        ) => {
            if id != actual
                || path != actual_path
                || first > offset
                || offset - first > 3
                || next_offset < first
                || next_offset - first != text.len()
                || text.len() > 65536
                || *next_offset > 4 * 1024 * 1024
                || (*has_more && text.is_empty())
            {
                return Err(invalid("invalid diff page"));
            }
        }
        (Request::Files { id, .. } | Request::Diff { id, .. }, Reply::Expired { id: actual })
            if id == actual => {}
        _ => return Err(invalid("review reply variant mismatch")),
    }
    Ok(())
}

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> Scope {
        Scope {
            workspace: WorkspaceKey::parse("a".repeat(64)).unwrap(),
            conversation: ConversationIdentity::Native(
                rsi_agent_session_protocol::SessionId::new("source").unwrap(),
            ),
        }
    }
    fn maximal_summary() -> Summary {
        use OmissionKind as K;
        let scope = Scope {
            conversation: ConversationIdentity::Native(
                rsi_agent_session_protocol::SessionId::new("s".repeat(256)).unwrap(),
            ),
            ..scope()
        };
        let max = u64::MAX.to_string();
        Summary {
            id: "a".repeat(32),
            scope,
            turn: Some(TurnId::new("t".repeat(256)).unwrap()),
            execution: max.clone(),
            accepted_seq: max.clone(),
            live_seq: max.clone(),
            started_ms: max.clone(),
            finished_ms: Some(max),
            phase: Phase::Partial,
            changed_files: 64,
            added_lines: u64::MAX,
            removed_lines: u64::MAX,
            omissions: [
                K::NonGit,
                K::RecoveredWithoutBaseline,
                K::Deadline,
                K::Capacity,
                K::Limit,
                K::Unreadable,
                K::Binary,
                K::Git,
                K::Unsettled,
                K::MissingBaseline,
            ]
            .map(|kind| Omission {
                kind,
                count: u32::MAX,
            })
            .into(),
        }
    }

    #[test]
    fn latest_requires_the_requested_scope_and_turn() {
        let summary = maximal_summary();
        let target = summary.scope.clone();
        let turn = summary.turn.clone();
        let reply = Reply::Summaries {
            items: vec![summary],
            next: None,
        };
        let read = |scope, turn| validate_reply(&Request::Latest { scope, turn }, &reply);
        read(target.clone(), None).unwrap();
        read(target.clone(), turn.clone()).unwrap();
        assert!(read(scope(), turn).is_err());
        assert!(read(target, Some(TurnId::new("different").unwrap())).is_err());
    }

    #[test]
    fn summary_and_diff_field_limits_fit_the_reply_envelope() {
        let summary = maximal_summary();
        let scope = summary.scope.clone();
        summary.validate().unwrap();
        assert!(serde_json::to_vec(&summary).unwrap().len() < 2048);
        let items = (0..32)
            .map(|id| Summary {
                id: format!("{id:032x}"),
                ..summary.clone()
            })
            .collect();
        let reply = Reply::Summaries {
            items,
            next: Some(format!("{:032x}", 31)),
        };
        validate_reply(
            &Request::List {
                scope: scope.clone(),
                after: None,
            },
            &reply,
        )
        .unwrap();
        assert!(serde_json::to_vec(&reply).unwrap().len() < 900 * 1024);

        let path = "\u{1}".repeat(4096);
        let request = Request::Diff {
            scope,
            id: summary.id.clone(),
            path: path.clone(),
            offset: 0,
        };
        let reply = Reply::Diff {
            id: summary.id,
            path,
            offset: 0,
            next_offset: 65536,
            has_more: true,
            text: "\u{1}".repeat(65536),
        };
        request.validate().unwrap();
        validate_reply(&request, &reply).unwrap();
        assert!(serde_json::to_vec(&reply).unwrap().len() < 1024 * 1024);
    }

    #[test]
    fn file_pages_keep_long_plain_names_and_bound_json_escapes() {
        let id = "b".repeat(32);
        let request = Request::Files {
            scope: scope(),
            id: id.clone(),
            offset: 0,
        };
        let reply = |files: &[FileChange]| Reply::Files {
            id: id.clone(),
            offset: 0,
            files: files.to_vec(),
            has_more: true,
        };
        for (char, count) in [('x', 900), ('\u{1}', 4000)] {
            let suffix = char.to_string().repeat(count);
            let files: Vec<_> = (0..65)
                .map(|i| FileChange {
                    path: format!("{i:02}{suffix}"),
                    previous_path: Some(suffix.clone()),
                    added: u64::MAX,
                    removed: u64::MAX,
                })
                .collect();
            let page = changed_file_page(&files).unwrap();
            validate_reply(&request, &reply(page)).unwrap();
            if char == 'x' {
                assert_eq!(page.len(), 64);
            } else {
                let sum = |rows: &[FileChange]| {
                    rows.iter()
                        .map(|row| serde_json::to_vec(row).unwrap().len())
                        .sum::<usize>()
                };
                assert!(sum(page) <= FILE_PAGE_BODY_BYTES);
                assert!(sum(&files[..=page.len()]) > FILE_PAGE_BODY_BYTES);
                assert!(validate_reply(&request, &reply(&files[..64])).is_err());
            }
        }
    }
    #[test]
    fn response_pages_reject_aliased_files_backward_diff_and_forged_scopes() {
        let id = "b".repeat(32);
        let request = Request::Files {
            scope: scope(),
            id: id.clone(),
            offset: 0,
        };
        let file = FileChange {
            path: "file.rs".into(),
            previous_path: None,
            added: 1,
            removed: 0,
        };
        assert!(
            validate_reply(
                &request,
                &Reply::Files {
                    id: id.clone(),
                    offset: 0,
                    files: vec![file.clone(), file],
                    has_more: false
                }
            )
            .is_err()
        );
        let request = Request::Diff {
            scope: scope(),
            id: id.clone(),
            path: "file.rs".into(),
            offset: 8,
        };
        assert!(
            validate_reply(
                &request,
                &Reply::Diff {
                    id: id.clone(),
                    path: "file.rs".into(),
                    offset: 9,
                    next_offset: 9,
                    has_more: false,
                    text: String::new()
                }
            )
            .is_err()
        );
        assert!(validate_reply(&request, &Reply::Expired { id: "c".repeat(32) }).is_err());
        assert!(
            Request::Diff {
                scope: scope(),
                id,
                path: "../secret".into(),
                offset: 0
            }
            .validate()
            .is_err()
        );
        let latest = Request::Latest {
            scope: scope(),
            turn: None,
        };
        assert!(
            validate_reply(
                &latest,
                &Reply::Summaries {
                    items: vec![],
                    next: None
                }
            )
            .is_ok()
        );
        assert!(
            validate_reply(
                &latest,
                &Reply::Summaries {
                    items: vec![],
                    next: Some("a".repeat(32))
                }
            )
            .is_err()
        );
        assert!(decimal("01").is_err());
        assert!(identity(&"B".repeat(32)).is_err());
    }
}
