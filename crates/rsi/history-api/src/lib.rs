//! Bounded lexical history and source-owned selected-reference operations.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use rsi_agent_session_protocol::{FrozenReference, ReferenceSelection, ReferenceSource, SessionId};
use rsi_api_protocol::{
    ApiClient, ApiError, OperationAccess, OperationClass, OperationEffect, OperationId,
    OperationSpec, RequestEncoding, Result, call_json,
};
pub use rsi_conversation::ConversationIdentity;
use rsi_workspace_protocol::WorkspaceKey;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
#[cfg(test)]
mod tests;

/// Exact query scope; conversation identity does not grant workspace authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    /// Coordinate key resolved through the current registry.
    pub workspace: WorkspaceKey,
    /// Explicit native or external conversation.
    pub conversation: ConversationIdentity,
}
/// Query range; identities select data but never supply permission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueryScope {
    /// Exact source.
    Conversation {
        /// Exact registered source.
        source: Scope,
    },
    /// All locally saved conversations at registered coordinates.
    Workspace {
        /// Complete coordinate key, independent of registration lifetime.
        workspace: WorkspaceKey,
    },
    /// All currently authorized registered sources on this Host.
    AccessibleHost,
}
impl QueryScope {
    /// Whether an exact source belongs to the requested range, independent of authority.
    pub fn contains(&self, source: &Scope) -> bool {
        match self {
            Self::Conversation { source: exact } => exact == source,
            Self::Workspace { workspace } => workspace == &source.workspace,
            Self::AccessibleHost => true,
        }
    }
}
/// Authorized summary; omitted unauthorized sources have no observable count.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryProgress {
    /// Discovery reached the end of this finite pass.
    pub discovery_complete: bool,
    /// A discovery/cache capacity boundary stopped progress.
    pub capacity_limited: bool,
    /// A metadata family or source Header failed; a fresh pass retries it.
    pub metadata_unavailable: bool,
    /// Currently authorized cached sources in this range.
    pub visible_sources: usize,
    /// Sources whose observed horizon still needs indexing.
    pub pending_sources: usize,
    /// Last retained discovery continuation, if any.
    pub continuation: Option<String>,
}
/// Source-owned indexing status.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceCoverage {
    /// Bounded owner-derived workspace display text.
    pub label: String,
    /// This pass could not read the admitted source; refresh retries it.
    pub unavailable: bool,
    /// Registered exact source.
    pub scope: Scope,
    /// Derived coverage, never source truth.
    pub coverage: Coverage,
    /// Whether current human policy permits reference capture.
    pub reference_allowed: bool,
}
/// A cross-conversation candidate retaining the source required for Read/Freeze.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Match {
    /// Bounded owner-derived workspace display text.
    pub label: String,
    /// Exact source coordinates selected by the owner.
    pub scope: Scope,
    /// Candidate, whose original must be reread.
    pub hit: Hit,
    /// Ordered offsets in the preview, independent of original selection.
    pub highlights: Vec<Highlight>,
    /// Protected history can be read but never captured.
    pub reference_allowed: bool,
}
/// Stable read continuation, invalidated by content or authority-set changes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryCursor {
    /// Cache reconstruction identity.
    pub generation: String,
    /// Canonical monotonic content revision.
    pub revision: String,
    /// Exact lexical query.
    pub query: String,
    /// Exact range.
    pub scope: QueryScope,
    /// Actual caller correlation.
    pub caller: String,
    /// Current admitted-source-set fingerprint.
    pub visibility: String,
    /// Exclusive result row.
    pub after: String,
}
fn hex_identity(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn source_cursor(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 67
        && bytes.len() <= 321
        && matches!(bytes[0], b'n' | b'e')
        && (bytes.len() - 65).is_multiple_of(2)
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}
/// Candidate source coordinate and full original digest; never authoritative text.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hit {
    /// Exact Header or observed epoch.
    pub source: ReferenceSource,
    /// Full original range before the user selects a fragment.
    pub original: ReferenceSelection,
    /// Untrusted index preview, at most 2048 UTF-8 bytes.
    pub preview: String,
}
impl Hit {
    /// Validates finite wire input, without authorizing or verifying indexed content.
    pub fn validate(&self) -> Result<()> {
        self.source.validate().map_err(invalid)?;
        self.original.validate().map_err(invalid)?;
        if self.original.start != 0
            || self.preview.len() > 2048
            || self.preview.len() > self.original.end
        {
            return Err(invalid("invalid history preview"));
        }
        Ok(())
    }
}
mod sequence {
    use serde::{Deserialize as _, Deserializer, Serializer};
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "Serde borrows the field."
    )]
    pub(super) fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(decoder: D) -> Result<u64, D::Error> {
        let text = String::deserialize(decoder)?;
        super::decimal(&text).map_err(serde::de::Error::custom)
    }
}

/// Explicit per-source indexing coverage, including stable omissions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    /// Exact native Header or observed epoch currently indexed.
    pub source: ReferenceSource,
    /// Last examined original sequence, in canonical decimal.
    #[serde(with = "sequence")]
    pub indexed_through: u64,
    /// Last observed source horizon, in canonical decimal.
    #[serde(with = "sequence")]
    pub observed_through: u64,
    /// Count of originals or fields excluded by finite limits.
    #[serde(with = "sequence")]
    pub omissions: u64,
    /// Whether another batch is required as of this observation.
    pub has_more: bool,
}
impl Coverage {
    /// Validates durable or remote progress without equating observations with Facts.
    pub fn validate(&self) -> Result<()> {
        self.source.validate().map_err(invalid)?;
        if self.indexed_through > self.observed_through
            || (!self.has_more && self.indexed_through < self.observed_through)
        {
            return Err(invalid("invalid history progress"));
        }
        Ok(())
    }
}
/// Half-open UTF-16 code-unit range in the preview.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Highlight {
    /// Inclusive start.
    pub start: usize,
    /// Exclusive end.
    pub end: usize,
}

/// A single authorized page of live history search.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    /// Exact source, Workspace or authorized catalog.
    pub scope: QueryScope,
    /// Literal terms.
    pub query: String,
    /// Result cursor from a previous completion.
    pub after: Option<QueryCursor>,
    /// Discovery continuation for a partial index.
    pub continuation: Option<String>,
}

impl SearchRequest {
    /// Reuse the indexed query and discovery boundaries without a second request.
    pub fn into_query(self) -> Result<Request> {
        let Self {
            scope,
            query,
            after,
            continuation,
        } = self;
        let request = match after {
            Some(cursor) if continuation.is_none() => Request::Query {
                scope,
                query,
                after: Some(cursor),
            },
            Some(_) => return Err(invalid("choose one history continuation")),
            None => Request::DiscoverQuery {
                scope,
                query,
                after: continuation,
            },
        };
        request.validate()?;
        Ok(request)
    }
}

/// Maximum candidates published under a single access check.
pub const SEARCH_BATCH: usize = 8;

/// Navigation metadata for the first native match on a page.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionLabel {
    /// Manual, generated or first-prompt title, when one exists.
    pub title: Option<String>,
    /// The Session is hidden in ordinary navigation.
    pub archived: bool,
}

fn validate_labels(matches: &[Match], labels: &BTreeMap<SessionId, SessionLabel>) -> Result<()> {
    for (id, label) in labels {
        let in_frame = matches.iter().any(|item| item.native_session() == Some(id));
        if !in_frame
            || label.title.as_ref().is_some_and(|title| {
                title.is_empty() || title.len() > 256 || title.chars().any(char::is_control)
            })
        {
            return Err(invalid("invalid history Session label"));
        }
    }
    Ok(())
}

/// Streamed search candidates or the terminal outcome for the page.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SearchFrame {
    /// Authorized results in stable query order.
    Matches {
        /// One to eight candidates.
        matches: Vec<Match>,
        /// Current labels, restricted to native identities in this frame.
        labels: BTreeMap<SessionId, SessionLabel>,
    },
    /// No more candidates on this page.
    Done {
        /// Authorized coverage at publication.
        progress: QueryProgress,
        /// Next query page if available.
        next: Option<QueryCursor>,
    },
    /// The view used by the query cursor changed.
    Stale {
        /// Human-readable diagnostic.
        reason: String,
    },
}

/// Closed history request; each operation has its own advertised API identity.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Discover finite saved metadata and advance one admitted source.
    Discover {
        /// Requested discovery range.
        scope: QueryScope,
        /// Opaque retained pass continuation.
        after: Option<String>,
    },
    /// Discover and index bounded pending sources within one Host slice, then search indexed text.
    DiscoverQuery {
        /// Requested search range.
        scope: QueryScope,
        /// Literal lexical query.
        query: String,
        /// Optional retained discovery continuation.
        after: Option<String>,
    },
    /// Search already indexed text across conversations.
    Query {
        /// Requested search range.
        scope: QueryScope,
        /// Literal lexical query.
        query: String,
        /// Previous stable read continuation.
        after: Option<QueryCursor>,
    },
    /// Inspect authorized coverage in pages of at most 64 sources.
    Progress {
        /// Requested coverage range.
        scope: QueryScope,
        /// Exclusive source key.
        after: Option<String>,
    },
    /// Reset at most 64 currently admitted sources in one Workspace.
    Reset {
        /// Exact Workspace range; global resets are rejected.
        scope: QueryScope,
        /// Last reset source key, for interruptible continuation.
        after: Option<String>,
    },
    /// Advance one finite batch.
    Advance {
        /// Exact source scope.
        scope: Scope,
    },
    /// Reread an original and return one scalar-aligned window.
    Read {
        /// Exact source scope.
        scope: Scope,
        /// Untrusted candidate to verify.
        hit: Hit,
        /// UTF-8 byte cursor, at most 1 MiB.
        offset: usize,
    },
    /// Freeze a user selection for the actual target.
    Freeze {
        /// Exact source scope.
        scope: Scope,
        /// Original to reread.
        hit: Hit,
        /// Actual receiving Session.
        target: SessionId,
        /// Inclusive UTF-8 byte start.
        start: usize,
        /// Exclusive UTF-8 byte end.
        end: usize,
    },
    /// Discard this source's derived index and reset coverage.
    Rebuild {
        /// Exact source scope.
        scope: Scope,
    },
}
impl Request {
    /// Returns the exact authorized scope for every operation.
    pub fn scope(&self) -> Option<&Scope> {
        match self {
            Self::Advance { scope }
            | Self::Read { scope, .. }
            | Self::Freeze { scope, .. }
            | Self::Rebuild { scope } => Some(scope),
            Self::Discover { scope, .. }
            | Self::DiscoverQuery { scope, .. }
            | Self::Query { scope, .. }
            | Self::Progress { scope, .. }
            | Self::Reset { scope, .. } => {
                if let QueryScope::Conversation { source } = scope {
                    Some(source)
                } else {
                    None
                }
            }
        }
    }
    /// Validates external request bounds before any source work.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Discover { after, .. } => {
                if after.as_ref().is_some_and(|s| !hex_identity(s, 32)) {
                    return Err(invalid("invalid discovery continuation"));
                }
            }
            Self::DiscoverQuery { query, after, .. } => {
                if after.as_ref().is_some_and(|s| !hex_identity(s, 32)) {
                    return Err(invalid("invalid discovery continuation"));
                }
                if query.trim().is_empty()
                    || query.len() > 256
                    || query.chars().any(char::is_control)
                {
                    return Err(invalid("history query must contain 1..=256 bytes"));
                }
            }
            Self::Reset { scope, after } => {
                if !matches!(scope, QueryScope::Workspace { .. })
                    || after.as_ref().is_some_and(|s| !source_cursor(s))
                {
                    return Err(invalid(
                        "reset requires a Workspace and valid source cursor",
                    ));
                }
            }
            Self::Progress { after, .. } => {
                if after.as_ref().is_some_and(|s| !source_cursor(s)) {
                    return Err(invalid("invalid progress cursor"));
                }
            }
            Self::Query {
                scope,
                query,
                after,
            } => {
                if query.trim().is_empty()
                    || query.len() > 256
                    || query.chars().any(char::is_control)
                {
                    return Err(invalid("history query must contain 1..=256 bytes"));
                }
                if let Some(cursor) = after {
                    if cursor.scope != *scope
                        || cursor.query != *query
                        || !hex_identity(&cursor.generation, 32)
                        || !hex_identity(&cursor.caller, 64)
                        || !hex_identity(&cursor.visibility, 64)
                        || decimal(&cursor.after)? == 0
                    {
                        return Err(invalid("invalid query cursor"));
                    }
                    decimal(&cursor.revision)?;
                }
            }
            Self::Read { hit, offset, .. } => {
                hit.validate()?;
                if *offset > hit.original.end {
                    return Err(invalid("original cursor exceeds text"));
                }
            }
            Self::Freeze {
                hit, start, end, ..
            } => {
                hit.validate()?;
                if start >= end || *end > hit.original.end {
                    return Err(invalid("selected range exceeds original"));
                }
            }
            Self::Advance { .. } | Self::Rebuild { .. } => {}
        }
        Ok(())
    }
    /// Registered name selected by the wire request tag.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Discover { .. } => "discover",
            Self::DiscoverQuery { .. } => "discover_query",
            Self::Query { .. } => "query",
            Self::Progress { .. } => "progress",
            Self::Reset { .. } => "reset",
            Self::Advance { .. } => "advance",
            Self::Read { .. } => "read",
            Self::Freeze { .. } => "freeze",
            Self::Rebuild { .. } => "rebuild",
        }
    }
    /// Advertised wire operation including its effect classification.
    pub fn spec(&self) -> OperationSpec {
        operation_spec(self.name())
    }
}
/// Exact operation specifications for API registration and negotiation.
pub fn operations() -> Vec<OperationSpec> {
    [
        "advance",
        "search-stream",
        "read",
        "freeze",
        "rebuild",
        "discover",
        "discover_query",
        "query",
        "progress",
        "reset",
    ]
    .map(operation_spec)
    .into()
}
/// Subscription descriptor for one page of authorized results.
pub fn search_stream() -> OperationSpec {
    operation_spec("search-stream")
}
fn operation_spec(name: &str) -> OperationSpec {
    let subscription = name == "search-stream";
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("history", name, 2).expect("static history operation"),
        access: OperationAccess::Authenticated,
        class: if subscription {
            OperationClass::Subscription
        } else {
            OperationClass::Data
        },
        effect: if matches!(name, "search-stream" | "read" | "query" | "progress") {
            OperationEffect::Read
        } else {
            OperationEffect::Mutation
        },
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 16384,
        maximum_response_bytes: 1024 * 1024,
    }
}
/// Bounded response without execution or source-control authority.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    /// A query continuation no longer represents this content or authority view.
    Stale {
        /// Bounded reason requiring a fresh query.
        reason: String,
    },
    /// Cross-conversation candidates in stable row order.
    Matches {
        /// Authorized coverage at this observation.
        progress: QueryProgress,
        /// Bounded source-labelled candidates.
        matches: Vec<Match>,
        /// Stable read continuation.
        next: Option<QueryCursor>,
    },
    /// Authorized discovery and per-source indexing diagnostics.
    Progress {
        /// Authorized aggregate coverage.
        progress: QueryProgress,
        /// Bounded source status page.
        sources: Vec<SourceCoverage>,
        /// Exclusive source key for another coverage page.
        next: Option<String>,
    },
    /// Index progress after one step or explicit rebuild.
    Coverage {
        /// Current progress.
        coverage: Coverage,
    },
    /// Exact original source text after owner reread and digest validation.
    Original {
        /// Verified candidate coordinates.
        hit: Hit,
        /// Actual scalar-aligned start.
        offset: usize,
        /// Exclusive next cursor.
        next_offset: usize,
        /// Remaining original bytes exist.
        has_more: bool,
        /// At most 64 KiB of original text.
        text: String,
    },
    /// Immutable target-bound CAS descriptor.
    Frozen {
        /// Source-owned captured reference.
        reference: FrozenReference,
    },
}
/// Canonical source coordinate parser; no JS numeric rounding is accepted.
pub fn decimal(text: &str) -> Result<u64> {
    rsi_api_protocol::parse_decimal_u64(text).ok_or_else(|| invalid("invalid history coordinate"))
}
fn invalid(e: impl std::fmt::Display) -> ApiError {
    ApiError::Invalid(e.to_string())
}
#[derive(Serialize, Deserialize)]
enum Never {}
/// API client used by terminal, GUI and opt-in model tools.
#[derive(Clone, Debug)]
pub struct Client {
    api: Arc<dyn ApiClient>,
}
impl Client {
    /// Read a search subscription and verify each returned source against its range.
    pub async fn search(
        &self,
        request: SearchRequest,
    ) -> Result<futures_util::stream::BoxStream<'static, Result<SearchFrame>>> {
        use futures_util::StreamExt as _;
        let spec = search_stream();
        let body = self
            .api
            .input_budget(spec.class)
            .encode(&request, spec.maximum_request_bytes)?;
        let query = request.into_query()?;
        let rsi_api_protocol::ApiOutput::Stream(stream) = self.api.call(&spec, body).await? else {
            return Err(invalid("expected a history stream"));
        };
        let mut count = 0;
        let mut terminal = false;
        Ok(stream
            .map(move |item| {
                let message = item?;
                if terminal || message.binary.is_some() {
                    return Err(invalid("unexpected history stream frame"));
                }
                let frame: SearchFrame =
                    serde_json::from_slice(message.json.as_bytes()).map_err(invalid)?;
                let (scope, text, previous) = match &query {
                    Request::Query {
                        scope,
                        query,
                        after,
                    } => (scope, query, after.as_ref()),
                    Request::DiscoverQuery { scope, query, .. } => (scope, query, None),
                    _ => unreachable!("validated history stream"),
                };
                match &frame {
                    SearchFrame::Matches { matches, labels } => {
                        count += matches.len();
                        if !(1..=SEARCH_BATCH).contains(&matches.len()) || count > 64 {
                            return Err(invalid("invalid search batch size"));
                        }
                        for item in matches {
                            item.validate(scope)?;
                        }
                        validate_labels(matches, labels)?;
                    }
                    SearchFrame::Done { progress, next } => {
                        validate_progress(progress)?;
                        validate_cursor(scope, text, previous, next.as_ref(), count)?;
                        terminal = true;
                    }
                    SearchFrame::Stale { reason } => {
                        if count != 0 || reason.len() > 512 {
                            return Err(invalid("invalid history restart"));
                        }
                        terminal = true;
                    }
                }
                Ok(frame)
            })
            .boxed())
    }

    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    /// Executes one bounded request, never retrying an uncertain mutation.
    pub async fn call(&self, request: Request) -> Result<Reply> {
        request.validate()?;
        let reply =
            match call_json::<_, Reply, Never>(&*self.api, &request.spec(), &request).await? {
                Ok(reply) => reply,
                Err(never) => match never {},
            };
        validate_reply(&request, &reply)?;
        Ok(reply)
    }
}
fn encoded_json_len<T: Serialize>(value: &T) -> Result<usize> {
    struct ByteCounter(usize);
    impl std::io::Write for ByteCounter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).map_err(invalid)?;
    Ok(counter.0)
}

/// Validates response bounds and its correlation with the actual request.
#[expect(
    clippy::too_many_lines,
    reason = "One exhaustive request/reply matrix keeps correlation and bounds at the wire boundary."
)]
pub fn validate_reply(request: &Request, reply: &Reply) -> Result<()> {
    match (request, reply) {
        (Request::Query { .. }, Reply::Stale { reason }) if reason.len() <= 256 => return Ok(()),
        (
            Request::Query {
                scope,
                query,
                after,
            },
            Reply::Matches {
                progress,
                matches,
                next,
            },
        ) => {
            validate_matches_reply(
                scope,
                query,
                after.as_ref(),
                progress,
                matches,
                next.as_ref(),
                reply,
            )?;
            return Ok(());
        }
        (
            Request::DiscoverQuery { scope, query, .. },
            Reply::Matches {
                progress,
                matches,
                next,
            },
        ) => {
            validate_matches_reply(scope, query, None, progress, matches, next.as_ref(), reply)?;
            return Ok(());
        }
        (
            Request::Discover { scope, .. }
            | Request::Progress { scope, .. }
            | Request::Reset { scope, .. },
            Reply::Progress {
                progress,
                sources,
                next,
            },
        ) => {
            validate_progress(progress)?;
            if sources.len() > 64
                || next.as_ref().is_some_and(|s| !source_cursor(s))
                || encoded_json_len(reply)? > 256 * 1024
            {
                return Err(invalid("history progress exceeds limit"));
            }
            for source in sources {
                source.coverage.validate()?;
                if source.label.len() > 512
                    || !scope.contains(&source.scope)
                    || !source_matches(&source.scope, &source.coverage.source)
                {
                    return Err(invalid("history progress source mismatch"));
                }
            }
            return Ok(());
        }
        (Request::Advance { .. } | Request::Rebuild { .. }, Reply::Coverage { coverage }) => {
            coverage.validate()?;
        }
        (
            Request::Read { hit, offset, .. },
            Reply::Original {
                hit: actual,
                offset: start,
                next_offset,
                has_more,
                text,
            },
        ) => {
            actual.validate()?;
            if hit != actual
                || start > offset
                || offset - start > 3
                || next_offset < start
                || next_offset - start != text.len()
                || text.len() > 65536
                || *next_offset > hit.original.end
                || *has_more != (*next_offset < hit.original.end)
            {
                return Err(invalid("original response mismatch"));
            }
        }
        (
            Request::Freeze {
                hit,
                target,
                start,
                end,
                ..
            },
            Reply::Frozen { reference },
        ) => {
            reference.validate().map_err(invalid)?;
            let mut selection = hit.original.clone();
            selection.start = *start;
            selection.end = *end;
            if reference.metadata.source != hit.source
                || reference.metadata.target.session_id != *target
                || reference.metadata.capture
                    != (rsi_agent_session_protocol::ReferenceCapture::Selected { selection })
            {
                return Err(invalid("frozen selection mismatch"));
            }
        }
        _ => return Err(invalid("history reply variant mismatch")),
    }
    validate_source(request, reply)
}
fn validate_source(request: &Request, reply: &Reply) -> Result<()> {
    let source = match reply {
        Reply::Coverage { coverage } => &coverage.source,
        Reply::Original { hit, .. } => &hit.source,
        Reply::Frozen { reference } => &reference.metadata.source,
        Reply::Matches { .. } | Reply::Progress { .. } | Reply::Stale { .. } => {
            return Err(invalid("unexpected aggregate reply"));
        }
    };
    if !source_matches(
        request
            .scope()
            .ok_or_else(|| invalid("missing exact source"))?,
        source,
    ) {
        return Err(invalid("history conversation mismatch"));
    }
    Ok(())
}
fn source_matches(scope: &Scope, source: &ReferenceSource) -> bool {
    match (&scope.conversation, source) {
        (ConversationIdentity::Native(id), ReferenceSource::Native { binding }) => {
            *id == binding.session_id
        }
        (
            ConversationIdentity::External(id),
            ReferenceSource::Observed {
                owner,
                id: original,
                ..
            },
        ) => owner == "acp" && id.as_str() == original,
        _ => false,
    }
}
impl Match {
    /// Session identity for a native hit, independent of coincident external IDs.
    pub fn native_session(&self) -> Option<&SessionId> {
        match &self.scope.conversation {
            ConversationIdentity::Native(session) => Some(session),
            ConversationIdentity::External(_) => None,
        }
    }

    fn validate(&self, scope: &QueryScope) -> Result<()> {
        self.hit.validate()?;
        if self.label.len() > 512
            || !scope.contains(&self.scope)
            || !source_matches(&self.scope, &self.hit.source)
        {
            return Err(invalid("history candidate mismatch"));
        }
        let mut offset = 0;
        let mut chars = self.hit.preview.chars();
        for span in &self.highlights {
            if span.start >= span.end || span.start < offset {
                return Err(invalid("invalid history highlight order"));
            }
            for boundary in [span.start, span.end] {
                while offset < boundary {
                    offset += chars
                        .next()
                        .ok_or_else(|| invalid("history highlight outside preview"))?
                        .len_utf16();
                }
                if offset != boundary {
                    return Err(invalid("history highlight splits a surrogate pair"));
                }
            }
        }
        Ok(())
    }
}

fn validate_matches_reply(
    scope: &QueryScope,
    query: &str,
    after: Option<&QueryCursor>,
    progress: &QueryProgress,
    matches: &[Match],
    next: Option<&QueryCursor>,
    reply: &Reply,
) -> Result<()> {
    validate_progress(progress)?;
    if matches.len() > 64 || encoded_json_len(reply)? > 256 * 1024 {
        return Err(invalid("history result exceeds limit"));
    }
    for (i, item) in matches.iter().enumerate() {
        item.validate(scope)?;
        if matches[..i].iter().any(|prior| {
            prior.scope == item.scope && prior.hit.original.record == item.hit.original.record
        }) {
            return Err(invalid("duplicate history record"));
        }
    }
    validate_cursor(scope, query, after, next, matches.len())
}
fn validate_cursor(
    scope: &QueryScope,
    query: &str,
    after: Option<&QueryCursor>,
    next: Option<&QueryCursor>,
    count: usize,
) -> Result<()> {
    if let Some(next) = next {
        if count == 0
            || after.is_some_and(|p| {
                decimal(&next.after).unwrap_or(0) <= decimal(&p.after).unwrap_or(u64::MAX)
            })
        {
            return Err(invalid("history cursor did not advance"));
        }
        Request::Query {
            scope: scope.clone(),
            query: query.to_owned(),
            after: Some(next.clone()),
        }
        .validate()?;
    }
    Ok(())
}

fn validate_progress(progress: &QueryProgress) -> Result<()> {
    if progress.visible_sources > 4096
        || progress.pending_sources > progress.visible_sources
        || progress
            .continuation
            .as_ref()
            .is_some_and(|s| !hex_identity(s, 32))
        || (progress.capacity_limited || progress.metadata_unavailable)
            && progress.discovery_complete
    {
        return Err(invalid("invalid aggregate coverage"));
    }
    Ok(())
}

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
