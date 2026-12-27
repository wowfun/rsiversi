use super::{
    ApiClient, ApiError, Arc, Deserialize, HostEpoch, Never, OperationAccess, OperationClass,
    OperationEffect, OperationId, OperationSpec, RequestEncoding, Result, Serialize, call_json,
    revision,
};
pub use rsi_conversation::ConversationIdentity;
use rsi_session_protocol::ActivityRequest;

/// Maximum number of activity candidates in one page.
pub const MAXIMUM_ENTRIES: usize = 136;
/// Maximum encoded size of one attention page.
pub const MAXIMUM_PAGE_BYTES: usize = 256 * 1024;

/// Exact visible source cut, independent of execution authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Position {
    /// Native or external source owner.
    pub conversation: ConversationIdentity,
    /// Zero for append-only native history, otherwise the external replay epoch.
    pub epoch: String,
    /// Latest live native terminal or external prompt completion in the observed epoch.
    pub sequence: String,
}
impl Position {
    /// Parses the canonical epoch and sequence for this backend.
    pub fn coordinates(&self) -> Result<(u64, u64)> {
        let epoch = revision(&self.epoch)?;
        let sequence = revision(&self.sequence)?;
        if matches!(self.conversation, ConversationIdentity::Native(_)) != (epoch == 0)
            || matches!(self.conversation, ConversationIdentity::External(_))
                && (epoch > i64::MAX as u64 || sequence > i64::MAX as u64)
        {
            return Err(ApiError::Invalid("invalid attention position".into()));
        }
        Ok((epoch, sequence))
    }
}
/// Target identity revalidated by the owning broker when opened or answered.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    /// Exact native approval or question request.
    Native {
        /// Native broker tuple within the row's Session.
        request: ActivityRequest,
    },
    /// Exact ACP permission in one connection generation.
    External {
        /// Connection generation, encoded without precision loss.
        generation: String,
        /// Opaque peer request identity.
        request: String,
    },
}
/// First action available to a person opening a waiting conversation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingKind {
    /// A native or external permission.
    Approval,
    /// A question from the root agent.
    Question,
}

impl Target {
    /// Status label for this broker target.
    #[must_use]
    pub fn waiting_kind(&self) -> WaitingKind {
        match self {
            Self::Native {
                request: ActivityRequest::Question { .. },
            } => WaitingKind::Question,
            Self::Native {
                request: ActivityRequest::Approval { .. },
            }
            | Self::External { .. } => WaitingKind::Approval,
        }
    }
}

/// Presentation priority; no member implies external-effect settlement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// An exact human interaction is pending.
    Waiting,
    /// Current owner confirms nonterminal work.
    Running,
    /// Current ownership cannot establish a running or settled state.
    Unknown,
    /// A live completion or an explicit reminder awaits reading.
    Unread,
}
/// Host-shared reminder state for one authorized conversation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    /// A completion beyond the latest acknowledged cut.
    pub unseen: bool,
    /// An explicit reminder that survives automatic acknowledgments.
    pub manual: bool,
    /// The most recent completion ended in error.
    pub failed: bool,
}

impl Reading {
    /// Whether the conversation should show an unread reminder.
    pub fn unread(self) -> bool {
        self.manual || self.unseen
    }
}

/// One attention candidate without transcript text, configuration or credentials.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Exact source and observed watermark.
    pub position: Position,
    /// Current presentation priority.
    pub status: Status,
    /// First exact pending human action, only when waiting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_kind: Option<WaitingKind>,
    /// Visible running descendants in the current authorized roster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_subagents: Option<std::num::NonZeroU8>,
    /// Reading state, independent of the current running/waiting priority.
    pub reading: Reading,
    /// At most 32 pending interaction identities.
    pub targets: Vec<Target>,
}
/// Complete bounded attention read for the authenticated caller.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    /// Current owner identity; writes must retain this fence.
    pub host_epoch: HostEpoch,
    /// At most 136 distinct candidates, in priority and identity order.
    pub entries: Vec<Entry>,
    /// Some candidates or targets were omitted due to their explicit bounds.
    pub truncated: bool,
}
impl Page {
    /// Validates remote/durable identities and bounded presentation metadata.
    pub fn validate(&self) -> Result<()> {
        if self.entries.len() > MAXIMUM_ENTRIES {
            return Err(ApiError::Invalid("attention row bound".into()));
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.entries {
            entry.position.coordinates()?;
            if !seen.insert(&entry.position.conversation)
                || entry.targets.len() > 32
                || entry.waiting_kind != entry.targets.first().map(Target::waiting_kind)
                || entry.running_subagents.is_some_and(|count| {
                    count.get() > 64
                        || matches!(
                            entry.position.conversation,
                            ConversationIdentity::External(_)
                        )
                })
                || (entry.status == Status::Waiting) == entry.targets.is_empty()
            {
                return Err(ApiError::Invalid("invalid attention targets".into()));
            }
            for target in &entry.targets {
                let valid = match (target, &entry.position.conversation) {
                    (Target::Native { request }, ConversationIdentity::Native(_)) => {
                        request.has_valid_identity()
                    }
                    (
                        Target::External {
                            generation,
                            request,
                        },
                        ConversationIdentity::External(_),
                    ) => {
                        revision(generation)? > 0
                            && (1..=256).contains(&request.len())
                            && !request.chars().any(char::is_control)
                    }
                    _ => return Err(ApiError::Invalid("attention backend mismatch".into())),
                };
                if !valid {
                    return Err(ApiError::Invalid(
                        "invalid attention request identity".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}
/// Closed authenticated attention API.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    /// Read current-owner metadata.
    Read,
    /// Subscribe to complete changes visible to the caller.
    Follow,
    /// Acknowledge one explicitly displayed source cut.
    Mark,
}
impl Operation {
    /// Returns the exact bounded authenticated operation descriptor.
    ///
    /// # Panics
    /// Static API names are valid identifiers.
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "attention",
                match self {
                    Self::Read => "read",
                    Self::Follow => "follow",
                    Self::Mark => "mark",
                },
                1,
            )
            .expect("static attention name"),
            access: OperationAccess::Authenticated,
            class: match self {
                Self::Follow => OperationClass::Subscription,
                Self::Read | Self::Mark => OperationClass::Data,
            },
            effect: match self {
                Self::Read | Self::Follow => OperationEffect::Read,
                Self::Mark => OperationEffect::Mutation,
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: 4096,
            maximum_response_bytes: match self {
                Self::Mark => 512,
                Self::Read | Self::Follow => MAXIMUM_PAGE_BYTES,
            },
        }
    }
}
/// User or visible-transcript reading action.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadAction {
    /// Clear the manual reminder and advance through the observed completion.
    Read,
    /// Set a reminder without moving the shared read position.
    Unread,
    /// Advance the shared position and preserve the manual reminder.
    Acknowledge,
}

/// A reading action fenced to the observed Host generation.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    /// Intent from the authenticated caller.
    pub action: ReadAction,
    /// Exact observed Host.
    pub host_epoch: HostEpoch,
    /// Exact source cut displayed to this caller.
    pub position: Position,
}
/// Transport-independent client; an uncertain acknowledgment is never replayed.
#[derive(Clone, Debug)]
pub struct Client {
    api: Arc<dyn ApiClient>,
}
impl Client {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    /// Reads a bounded current-owner view.
    pub async fn read(&self) -> Result<Page> {
        let page = match call_json::<_, Page, Never>(
            self.api.as_ref(),
            &Operation::Read.spec(),
            &serde_json::json!({}),
        )
        .await?
        {
            Ok(page) => page,
            Err(never) => match never {},
        };
        Self::validate_page(page, &self.api.description().host_epoch)
    }

    fn validate_page(page: Page, epoch: &HostEpoch) -> Result<Page> {
        page.validate()?;
        if &page.host_epoch != epoch {
            return Err(ApiError::Unavailable);
        }
        Ok(page)
    }
    /// Opens a caller-scoped observation with an initial page and complete replacements.
    pub async fn follow(&self) -> Result<futures_util::stream::BoxStream<'static, Result<Page>>> {
        use futures_util::StreamExt as _;
        let spec = Operation::Follow.spec();
        let input = self
            .api
            .input_budget(spec.class)
            .encode(&(), spec.maximum_request_bytes)?;
        let rsi_api_protocol::ApiOutput::Stream(source) = self.api.call(&spec, input).await? else {
            return Err(ApiError::Invalid("expected attention subscription".into()));
        };
        let epoch = self.api.description().host_epoch.clone();
        Ok(source
            .map(move |frame| {
                let frame = frame?;
                if frame.binary.is_some() {
                    return Err(ApiError::Invalid("unexpected attention attachment".into()));
                }
                let page = serde_json::from_slice(frame.json.as_bytes())
                    .map_err(|_| ApiError::Invalid("invalid attention update".into()))?;
                Self::validate_page(page, &epoch)
            })
            .boxed())
    }

    /// Clears the shared reminder through the displayed position.
    pub async fn mark_read(&self, position: Position) -> Result<Position> {
        self.mark(Mark {
            host_epoch: self.api.description().host_epoch.clone(),
            position,
            action: ReadAction::Read,
        })
        .await
    }

    /// Changes the shared reminder through an observed cut.
    pub async fn mark(&self, request: Mark) -> Result<Position> {
        let position = &request.position;
        let (_, through) = position.coordinates()?;
        if request.host_epoch != self.api.description().host_epoch {
            return Err(ApiError::Unavailable);
        }
        let result = match call_json::<_, Position, Never>(
            self.api.as_ref(),
            &Operation::Mark.spec(),
            &request,
        )
        .await?
        {
            Ok(value) => value,
            Err(never) => match never {},
        };
        let (_, observed) = result.coordinates()?;
        if result.conversation != position.conversation
            || result.epoch != position.epoch
            || observed < through
        {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(result)
    }
}
