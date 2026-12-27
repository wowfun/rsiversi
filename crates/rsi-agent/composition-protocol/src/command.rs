//! Effect-free command callbacks frozen in one Agent composition generation.

use crate::{ContributionError, ContributionResult, Publication, ValidatedDomainProposal};
use async_trait::async_trait;
use rsi_agent_session_protocol::{
    AgentMessage, AgentMessageContent, AgentMessageSource, CommandArguments, CommandMessage,
    CommandMessageSource, CommandRevision, DomainStateView, MAXIMUM_COMMAND_INPUTS,
    MessageAttribution, MessageDelivery, MessageOptions, SessionCommandDescriptor,
    SessionCommandInvocation, SessionHeader,
};
use std::{fmt, sync::Arc};
use tokio_util::sync::CancellationToken;
mod draft;
mod outcome;
pub use draft::{
    AppliedDraftCommand, DraftCommandError, DraftCommandMutation, DraftCommandPreparation,
    DraftCommandResult, MAXIMUM_DRAFT_COMMAND_RECEIPTS, PreparedDraftCommand,
};
pub use outcome::{CommandOutcome, CommandOutcomeEvidence, CommandOutcomeOwner};

/// Immutable input captured before a command callback; no mutation authority.
#[derive(Clone, Debug)]
pub struct SessionCommandContext {
    /// Retained owner evidence; absent only for initial continuation reservations.
    pub outcome: Option<CommandOutcome>,
    /// Captured durable history; absent for unpublished drafts.
    pub history: Option<crate::CapturedFactHistory>,
    /// Exact immutable invocation identity, including internal reserve receipts.
    pub request_id: rsi_agent_session_protocol::DomainRequestId,
    /// Authoritative candidate or durable Session Header.
    pub header: Arc<SessionHeader>,
    /// Exact captured draft or durable control predecessor.
    pub revision: CommandRevision,
    /// Complete bounded domain set from that same predecessor.
    pub domains: Arc<[DomainStateView]>,
    /// Authenticated reserve input; absent on ordinary, draft and settle commands.
    pub continuation_input: Option<rsi_agent_session_protocol::ContinuationInput>,
}

/// Complete staged command output; its owner supplies the atomic publication evidence.
#[derive(Debug, Default)]
pub struct SessionCommandOutput {
    /// Typed complete replacements from this exact generation.
    pub domains: Vec<ValidatedDomainProposal>,
    /// Bounded messages published atomically with the replacements.
    pub inputs: Vec<CommandInput>,
    /// On an unpublished Session, publish the last steering input as its first turn.
    pub start_draft: bool,
    /// Resource and receipt guards retained through publication and notification.
    /// Initial automatic continuation reservations do not admit observers.
    pub publications: Vec<Publication>,
}
impl From<Vec<ValidatedDomainProposal>> for SessionCommandOutput {
    fn from(domains: Vec<ValidatedDomainProposal>) -> Self {
        Self {
            domains,
            inputs: vec![],
            start_draft: false,
            publications: vec![],
        }
    }
}

/// Proposed content; only the Session owner assigns its durable identity and source.
#[derive(Clone, Debug)]
pub struct CommandInput {
    /// Delivery intent, independent of the current scheduling state.
    pub delivery: MessageDelivery,
    /// Ordered model-visible blocks; external callers verify referenced objects.
    pub content: Vec<AgentMessageContent>,
    /// Optional original presentation identity and source.
    pub attribution: Option<MessageAttribution>,
}
impl CommandInput {
    /// Verify referenced files and images with the composing Scope before publication.
    ///
    /// # Errors
    /// Returns an error on cancellation, an unavailable reader, or an unreadable attachment.
    pub async fn verify_attachments(
        &self,
        context: &rsi_meta::Context,
        cancellation: &CancellationToken,
    ) -> ContributionResult<()> {
        let mut files = std::collections::HashSet::new();
        for block in &self.content {
            if cancellation.is_cancelled() {
                return Err(ContributionError::Closed);
            }
            match block {
                AgentMessageContent::File { file } if files.insert(file) => context
                    .lookup_local::<rsi_media_protocol::FileReadContract>()
                    .ok_or_else(|| {
                        ContributionError::Invalid("File attachment reader is unavailable".into())
                    })?
                    .verify(file)
                    .await
                    .map_err(|error| ContributionError::Invalid(error.to_string()))?,
                AgentMessageContent::Image { media, .. } => {
                    context
                        .lookup_local::<rsi_media_protocol::MediaContract>()
                        .ok_or_else(|| {
                            ContributionError::Invalid("Image reader is unavailable".into())
                        })?
                        .read(media)
                        .await
                        .map_err(|error| ContributionError::Invalid(error.to_string()))?;
                }
                AgentMessageContent::File { .. }
                | AgentMessageContent::Text { .. }
                | AgentMessageContent::Reference { .. } => {}
            }
        }
        Ok(())
    }

    /// Assigns provenance and validates the actual durable output batch.
    ///
    /// # Errors
    /// Rejects invalid content, invocation identities or aggregate capacity.
    pub fn prepare(
        invocation: &SessionCommandInvocation,
        inputs: Vec<Self>,
    ) -> ContributionResult<Vec<CommandMessage>> {
        let mut batch = Vec::new();
        Self::append(&mut batch, invocation, inputs)?;
        Ok(batch)
    }

    fn append(
        batch: &mut Vec<CommandMessage>,
        invocation: &SessionCommandInvocation,
        inputs: Vec<Self>,
    ) -> ContributionResult<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        if rsi_counters::observe!(Budgets, inputs.len() > MAXIMUM_COMMAND_INPUTS - batch.len()) {
            return Err(ContributionError::Capacity);
        }
        let digest = invocation
            .digest()
            .map_err(|error| ContributionError::Invalid(error.to_string()))?;
        batch.reserve_exact(inputs.len());
        for (ordinal, input) in inputs.into_iter().enumerate() {
            let source = CommandMessageSource {
                command: invocation.command.clone(),
                request_id: invocation.request_id.clone(),
                invocation_sha256: digest.clone(),
                ordinal: u32::try_from(ordinal).map_err(|_| ContributionError::Capacity)?,
                attribution: input.attribution.map(std::sync::Arc::new),
            };
            let message = AgentMessage {
                message_id: source
                    .message_id()
                    .map_err(|error| ContributionError::Invalid(error.to_string()))?,
                source: AgentMessageSource::Command { source },
                content: input.content,
                options: MessageOptions::default(),
            };
            message
                .validate()
                .map_err(|error| ContributionError::Invalid(error.to_string()))?;
            batch.push(CommandMessage {
                message: Arc::new(message),
                delivery: input.delivery,
            });
        }
        CommandMessage::validate_size(batch).map_err(|_| ContributionError::Capacity)
    }
}

pub(crate) fn initial_commit(
    baseline: &crate::DomainBaseline,
    inputs: &[CommandMessage],
    selection: &rsi_agent_session_protocol::GenerationSelection,
    workspace: Option<&rsi_agent_session_protocol::WorkspaceId>,
) -> ContributionResult<rsi_agent_session_protocol::DomainStateCommit> {
    let request_id = inputs.last().and_then(|input| match &input.message.source {
        AgentMessageSource::Command { source } if input.delivery == MessageDelivery::NextTurn => {
            Some(source.request_id.clone())
        }
        _ => None,
    });
    rsi_agent_session_protocol::DomainStateCommit::new_with_command_inputs(
        request_id,
        match workspace {
            Some(workspace_id) => {
                rsi_agent_session_protocol::DomainMutationSource::WorkspaceEnvironmentChanged {
                    selection: selection.clone(),
                    workspace_id: workspace_id.clone(),
                }
            }
            None => rsi_agent_session_protocol::DomainMutationSource::Generation {
                selection: selection.clone(),
                turn_id: None,
            },
        },
        baseline
            .commit()
            .map_or_else(Vec::new, |commit| commit.updates().to_vec()),
        inputs.to_vec(),
    )
    .map_err(|error| crate::ContributionError::Invalid(error.to_string()))
}

/// A command stages typed replacements; the Session owner performs the commit.
#[async_trait]
pub trait SessionCommand: fmt::Debug + Send + Sync + 'static {
    /// Whether a later revision still holds the exact unsettled input from this
    /// recoverable reserve command. Called only after verifying its original receipt.
    fn retains_pending_input(
        &self,
        _snapshot: &rsi_agent_session_protocol::DomainSnapshot,
        _input: &rsi_agent_session_protocol::ContinuationInput,
    ) -> bool {
        false
    }

    /// Validates its arguments and proposes one atomic state change outside framework locks.
    async fn execute(
        &self,
        context: &SessionCommandContext,
        arguments: &CommandArguments,
        cancellation: CancellationToken,
    ) -> ContributionResult<SessionCommandOutput>;
}

/// Bounded metadata paired with its exact linked callback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContinuationCommand {
    /// Requires an armed lease and exactly one complete reserved input.
    Reserve,
    /// Also permits cold claim of the exact pending input of a committed reserve.
    RecoverableReserve,
    /// Charges one idle round for delivery outside the local mailbox.
    Dispatch,
    /// May reconcile with a retained revoked lease; cannot authorize input.
    Settle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Audience {
    Application,
    Agent,
    Continuation(ContinuationCommand),
}

/// Bounded metadata paired with its exact linked callback.
#[derive(Clone, Debug)]
pub struct SessionCommandRegistration {
    descriptor: SessionCommandDescriptor,
    callback: Arc<dyn SessionCommand>,
    audience: Audience,
}

impl SessionCommandRegistration {
    /// Pairs validated metadata and a callback for unpublished generation admission.
    pub fn new(descriptor: SessionCommandDescriptor, callback: Arc<dyn SessionCommand>) -> Self {
        Self {
            descriptor,
            callback,
            audience: Audience::Application,
        }
    }
    /// Restricts dispatch to the Kernel's authenticated continuation service.
    /// This process-local flag is frozen with the callback, never supplied on the wire.
    #[must_use]
    pub fn continuation_only(mut self, kind: ContinuationCommand) -> Self {
        self.audience = Audience::Continuation(kind);
        self
    }
    /// Restricts this callback to a started Tool in the root's Agent tree.
    #[must_use]
    pub fn agent_only(mut self) -> Self {
        self.audience = Audience::Agent;
        self
    }
    /// Whether discovery, drafts and ordinary command requests may select this callback.
    pub const fn is_application(&self) -> bool {
        matches!(self.audience, Audience::Application)
    }
    /// Whether only Agent command dispatch can invoke this callback.
    pub const fn is_agent_only(&self) -> bool {
        matches!(self.audience, Audience::Agent)
    }
    /// Returns the internal reserve or settlement contract selected by registration.
    pub const fn continuation_kind(&self) -> Option<ContinuationCommand> {
        match self.audience {
            Audience::Continuation(kind) => Some(kind),
            _ => None,
        }
    }
    /// Returns immutable discovery metadata.
    pub const fn descriptor(&self) -> &SessionCommandDescriptor {
        &self.descriptor
    }
    /// Returns the exact pinned callback; consumers do not resolve another generation.
    pub fn callback(&self) -> &Arc<dyn SessionCommand> {
        &self.callback
    }
}
