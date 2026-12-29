//! Approval values and generation-owned Local registration contracts.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// Maximum bytes in one approval field.
pub const MAXIMUM_APPROVAL_FIELD_BYTES: usize = 4 * 1024;

/// Typed routing subject for one Agent effect approval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_field_names)]
pub struct ApprovalSubject {
    session_id: String,
    turn_id: String,
    effect_id: String,
}

impl<'de> Deserialize<'de> for ApprovalSubject {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(clippy::struct_field_names)]
        struct WireSubject {
            session_id: String,
            turn_id: String,
            effect_id: String,
        }

        let wire = WireSubject::deserialize(deserializer)?;
        Self::new(wire.session_id, wire.turn_id, wire.effect_id).map_err(serde::de::Error::custom)
    }
}

impl ApprovalSubject {
    /// Creates one bounded non-secret routing subject.
    pub fn new(
        session_id: impl Into<String>,
        turn_id: impl Into<String>,
        effect_id: impl Into<String>,
    ) -> Result<Self> {
        let subject = Self {
            session_id: session_id.into(),
            turn_id: turn_id.into(),
            effect_id: effect_id.into(),
        };
        validate_field("approval session identity", &subject.session_id)?;
        validate_field("approval turn identity", &subject.turn_id)?;
        validate_field("approval effect identity", &subject.effect_id)?;
        Ok(subject)
    }

    /// Returns the exact session identity.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns the exact turn identity.
    pub fn turn_id(&self) -> &str {
        &self.turn_id
    }

    /// Returns the exact effect identity.
    pub fn effect_id(&self) -> &str {
        &self.effect_id
    }
}

/// Exact prepared effect metadata; requested sandbox policy is not enforcement evidence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalReview {
    /// The owner can save this prepared scope through a separate Session command.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_remember: bool,
    /// Exact target lease and optional process-plan correlation, separate from the arguments digest.
    pub execution: Option<rsi_execution_protocol::ExecutionReview>,
    /// Canonical prepared arguments, without truncation.
    pub arguments: serde_json::Value,
    /// Absolute working directory frozen for execution.
    pub cwd: String,
    /// Requested sandbox mode.
    pub sandbox: String,
    /// Canonical prepared request digest.
    pub request_sha256: String,
}

impl ApprovalReview {
    fn validate_fields(&self) -> Result<()> {
        if !rsi_workspace_path::is_absolute(&self.cwd)
            || self.cwd.len() > MAXIMUM_APPROVAL_FIELD_BYTES
            || self.cwd.chars().any(char::is_control)
            || !matches!(
                self.sandbox.as_str(),
                "read-only" | "workspace-write" | "danger-full-access"
            )
            || self.request_sha256.len() != 64
            || !self
                .request_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(ApprovalError::InvalidInput(
                "prepared effect review exceeds its bounds".into(),
            ));
        }
        Ok(())
    }
}

/// Admitted live request. Clones share the prepared review and its exact byte charge.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(try_from = "RequestFields")]
pub struct ApprovalRequest {
    data: Arc<RequestFields>,
    encoded_len: usize,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestFields {
    subject: ApprovalSubject,
    id: String,
    action: String,
    reason: String,
    review: Option<ApprovalReview>,
}

impl Serialize for ApprovalRequest {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.data.serialize(serializer)
    }
}

impl ApprovalRequest {
    /// Admits a complete live request before dispatch.
    pub fn new(
        subject: ApprovalSubject,
        id: String,
        action: String,
        reason: String,
        review: Option<ApprovalReview>,
    ) -> Result<Self> {
        Self::try_from(RequestFields {
            subject,
            id,
            action,
            reason,
            review,
        })
    }

    /// Exact Session, Turn and effect routing subject.
    pub fn subject(&self) -> &ApprovalSubject {
        &self.data.subject
    }

    /// Exact request identity.
    pub fn id(&self) -> &str {
        &self.data.id
    }

    /// Short effect action.
    pub fn action(&self) -> &str {
        &self.data.action
    }

    /// Human-facing reason.
    pub fn reason(&self) -> &str {
        &self.data.reason
    }

    /// Prepared effect, when this request protects a Tool call.
    pub fn review(&self) -> Option<&ApprovalReview> {
        self.data.review.as_ref()
    }

    /// Exact compact JSON byte length.
    pub const fn encoded_len(&self) -> usize {
        self.encoded_len
    }
}

impl TryFrom<RequestFields> for ApprovalRequest {
    type Error = ApprovalError;

    fn try_from(mut data: RequestFields) -> Result<Self> {
        const ARGUMENT_BYTES: usize = 4 * 1024 * 1024;
        validate_field("approval id", &data.id)?;
        validate_field("approval action", &data.action)?;
        validate_field("approval reason", &data.reason)?;
        let encoded_len = if let Some(review) = &mut data.review {
            review.validate_fields()?;
            // Charge arguments separately so an over-limit value stops early.
            // Measure the rest once with null in its place.
            let arguments = review.arguments.take();
            let argument_len = encoded_json_len(&arguments, ARGUMENT_BYTES)?;
            let envelope_len = encoded_json_len(&data, usize::MAX)? - b"null".len();
            data.review.as_mut().expect("review is present").arguments = arguments;
            envelope_len + argument_len
        } else {
            encoded_json_len(&data, usize::MAX)?
        };
        Ok(Self {
            data: Arc::new(data),
            encoded_len,
        })
    }
}

fn validate_field(kind: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.len() > MAXIMUM_APPROVAL_FIELD_BYTES {
        return Err(ApprovalError::InvalidInput(format!(
            "{kind} must be within 1..={MAXIMUM_APPROVAL_FIELD_BYTES} bytes"
        )));
    }
    Ok(())
}

fn encoded_json_len(value: &impl Serialize, maximum: usize) -> Result<usize> {
    rsi_meta_contract::write_bounded_compact_json(std::io::sink(), value, maximum)
        .map_err(|error| ApprovalError::InvalidInput(error.to_string()))
}

/// Closed approval choice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Permit this one request.
    AllowOnce,
    /// Refuse this request.
    Deny,
}

/// Decision with durable-safe provenance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ApprovalOutcome {
    /// Final decision.
    pub decision: ApprovalDecision,
    /// Stable non-secret answerer identity.
    pub answerer: String,
    /// Optional bounded non-secret explanation.
    pub reason: Option<String>,
}

impl<'de> Deserialize<'de> for ApprovalOutcome {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireOutcome {
            decision: ApprovalDecision,
            answerer: String,
            reason: Option<String>,
        }

        let wire = WireOutcome::deserialize(deserializer)?;
        let outcome = Self {
            decision: wire.decision,
            answerer: wire.answerer,
            reason: wire.reason,
        };
        outcome
            .validate()
            .map(|()| outcome)
            .map_err(serde::de::Error::custom)
    }
}

impl ApprovalOutcome {
    /// Validates provenance bounds.
    pub fn validate(&self) -> Result<()> {
        if self.answerer.is_empty() || self.answerer.len() > MAXIMUM_APPROVAL_FIELD_BYTES {
            return Err(ApprovalError::InvalidInput(
                "approval answerer identity is empty or too large".into(),
            ));
        }
        if self
            .reason
            .as_ref()
            .is_some_and(|reason| reason.len() > MAXIMUM_APPROVAL_FIELD_BYTES)
        {
            return Err(ApprovalError::InvalidInput(
                "approval outcome reason is too large".into(),
            ));
        }
        Ok(())
    }
}

/// One live waterfall answerer. `None` means abstain.
#[async_trait]
pub trait ApprovalAnswerer: fmt::Debug + Send + Sync + 'static {
    /// Answers or abstains from one request.
    async fn answer(
        &self,
        request: ApprovalRequest,
        cancellation: CancellationToken,
    ) -> Result<Option<ApprovalOutcome>>;
}

/// Maximum simultaneously registered live approval answerers.
pub const MAXIMUM_APPROVAL_ANSWERERS: usize = 64;

/// Answerer registration surface.
pub trait ApprovalAnswerers: fmt::Debug + Send + Sync + 'static {
    /// Registers one answerer at its exact caller generation's composition position.
    fn register(
        &self,
        context: &rsi_meta::RegistrationContext,
        answerer: Arc<dyn ApprovalAnswerer>,
    ) -> Result<ApprovalLease>;
}

/// Live approval resolver.
#[async_trait]
pub trait Approval: fmt::Debug + Send + Sync + 'static {
    /// Resolves one request through the active answerer waterfall.
    async fn ask(
        &self,
        request: ApprovalRequest,
        cancellation: CancellationToken,
    ) -> Result<ApprovalOutcome>;
}

/// Nominal Local contract for [`Approval`].
#[derive(Debug)]
pub struct ApprovalContract;

impl LocalContract for ApprovalContract {
    const KEY: &'static str = "rsi.approval";
    type Service = dyn Approval;
}

/// Nominal Local contract for [`ApprovalAnswerers`].
#[derive(Debug)]
pub struct ApprovalAnswerersContract;

impl LocalContract for ApprovalAnswerersContract {
    const KEY: &'static str = "rsi.approval.answerers";
    type Service = dyn ApprovalAnswerers;
}

/// Closed approval failure taxonomy.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum ApprovalError {
    /// Malformed or out-of-bounds request/response.
    #[error("invalid approval value: {0}")]
    InvalidInput(String),
    /// Cooperative cancellation interrupted the waterfall.
    #[error("approval was cancelled")]
    Cancelled,
    /// Answerer failed.
    #[error("approval answerer failed: {0}")]
    Answerer(String),
}

/// Approval result.
pub type Result<T> = std::result::Result<T, ApprovalError>;

/// Exact generation-owned answerer registration lease.
#[derive(Debug)]
pub struct ApprovalLease(rsi_meta::RegistrationLease);

impl ApprovalLease {
    /// Wraps the registrar's exact Meta-owned contribution.
    pub fn from_registration(lease: rsi_meta::RegistrationLease) -> Self {
        Self(lease)
    }
    /// Withdraws this answerer and joins the exact effect cleanup.
    pub async fn dispose(&self) -> rsi_meta::CleanupReport {
        self.0.dispose().await
    }
}
