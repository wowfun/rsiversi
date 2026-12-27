//! Bounded synchronous human questions, independent of Agent durability and UI.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use tokio_util::sync::CancellationToken;

/// Maximum encoded size of a request or answer.
pub const MAXIMUM_QUESTION_BYTES: usize = 64 * 1024;

/// One stable action in a closed review; labels carry no action authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewChoice {
    /// Stable action identity.
    pub id: String,
    /// Display label.
    pub label: String,
}
/// Product-opaque closed review binding, distinct from suggested answers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedReview {
    /// Exact content/version binding assigned by the requester.
    pub binding: String,
    /// Closed choices in presentation order.
    pub choices: Vec<ReviewChoice>,
}
impl ClosedReview {
    fn validate(&self) -> Result<()> {
        validate_identity(&self.binding)?;
        if !(2..=8).contains(&self.choices.len()) {
            return Err(invalid("review requires two to eight choices"));
        }
        for (index, choice) in self.choices.iter().enumerate() {
            validate_identity(&choice.id)?;
            if self.choices[..index]
                .iter()
                .any(|prev| prev.id == choice.id)
                || choice.label.trim().is_empty()
                || choice.label.len() > 256
            {
                return Err(invalid(
                    "review choices require unique identities and bounded labels",
                ));
            }
        }
        Ok(())
    }
}
/// Typed response to a closed review, never inferred by the broker from prose.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewAnswer {
    /// Exact displayed request binding.
    pub binding: String,
    /// One choice identity from that request.
    pub choice_id: String,
    /// Optional human feedback, at most 4 KiB.
    pub feedback: Option<String>,
}
impl ReviewAnswer {
    fn validate(&self) -> Result<()> {
        validate_identity(&self.binding)?;
        validate_identity(&self.choice_id)?;
        if self.feedback.as_ref().is_some_and(|text| text.len() > 4096) {
            return Err(invalid("review feedback exceeds 4 KiB"));
        }
        Ok(())
    }
}

/// One prompt with optional suggestions; free text is always accepted.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    /// Unique identifier within the request.
    pub id: String,
    /// Human-readable prompt.
    pub prompt: String,
    /// Suggested answers in display order.
    #[serde(default)]
    pub options: Vec<String>,
    /// Let clients combine suggestions in a single answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_select: bool,
}

/// Exact live request exposed to all attached clients.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(try_from = "QuestionRequestWire")]
pub struct QuestionRequest {
    data: std::sync::Arc<QuestionRequestWire>,
    encoded_len: usize,
}

impl Serialize for QuestionRequest {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.data.serialize(serializer)
    }
}

impl QuestionRequest {
    /// Admits a complete request before the caller starts waiting.
    pub fn new(
        id: String,
        session_id: String,
        turn_id: String,
        questions: Vec<Question>,
        review: Option<ClosedReview>,
    ) -> Result<Self> {
        Self::try_from(QuestionRequestWire {
            review,
            id,
            session_id,
            turn_id,
            questions,
        })
    }

    /// Opaque identity allocated by the requester for this Host generation.
    pub fn id(&self) -> &str {
        &self.data.id
    }
    /// Exact owning Session.
    pub fn session_id(&self) -> &str {
        &self.data.session_id
    }
    /// Exact owning Turn.
    pub fn turn_id(&self) -> &str {
        &self.data.turn_id
    }
    /// One to three questions in answer order.
    pub fn questions(&self) -> &[Question] {
        &self.data.questions
    }
    /// Closed review variant, or ordinary questions when absent.
    pub fn review(&self) -> Option<&ClosedReview> {
        self.data.review.as_ref()
    }
    /// Compact JSON length of this immutable request.
    pub const fn encoded_len(&self) -> usize {
        self.encoded_len
    }
}

fn validate_questions(questions: &[Question]) -> Result<()> {
    if !(1..=3).contains(&questions.len()) {
        return Err(invalid("expected one to three questions"));
    }
    for (index, question) in questions.iter().enumerate() {
        validate_identity(&question.id)?;
        if questions[..index].iter().any(|prev| prev.id == question.id)
            || question.prompt.trim().is_empty()
            || question.options.len() > 8
            || question
                .options
                .iter()
                .any(|option| option.trim().is_empty())
        {
            return Err(invalid(
                "question identifiers must be unique; prompts and suggestions must be nonempty; at most eight suggestions are allowed",
            ));
        }
    }
    Ok(())
}

/// An admitted answer shared by the waiter and its live receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "QuestionAnswerWire")]
pub struct QuestionAnswer(std::sync::Arc<QuestionAnswerWire>);

impl QuestionAnswer {
    /// One nonempty text per question, in request order.
    pub fn text(answers: Vec<String>) -> Result<Self> {
        Self::try_from(QuestionAnswerWire {
            review: None,
            answers,
        })
    }

    /// An explicit action and optional feedback.
    pub fn closed(review: ReviewAnswer) -> Result<Self> {
        Self::try_from(QuestionAnswerWire {
            review: Some(review),
            answers: vec![],
        })
    }

    /// Text answers in request order. Empty for a closed review.
    pub fn answers(&self) -> &[String] {
        &self.0.answers
    }

    /// Explicit choice and feedback for a closed review.
    pub fn review(&self) -> Option<&ReviewAnswer> {
        self.0.review.as_ref()
    }

    /// Validates correspondence to this exact request.
    pub fn validate_for(&self, request: &QuestionRequest) -> Result<()> {
        match (self.review(), request.review()) {
            (Some(answer), Some(review))
                if answer.binding == review.binding
                    && review
                        .choices
                        .iter()
                        .any(|choice| choice.id == answer.choice_id) =>
            {
                return Ok(());
            }
            (None, None) => {}
            _ => return Err(invalid("answer does not match the exact closed review")),
        }
        if self.answers().len() != request.questions().len() {
            return Err(invalid("answer count does not match the request"));
        }
        Ok(())
    }

    /// Converts an explicit numbered terminal selection and optional feedback
    /// for the displayed closed review. Ordinary prose never chooses an action.
    pub fn select_review(request: &QuestionRequest, input: &str) -> Result<Self> {
        let review = request
            .review()
            .ok_or_else(|| invalid("request is not a closed review"))?;
        let input = input.trim();
        let (number, feedback) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        let index = number
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .ok_or_else(|| {
                invalid("enter a review choice number, optionally followed by feedback")
            })?;
        let choice = review
            .choices
            .get(index)
            .ok_or_else(|| invalid("review choice is out of range"))?;
        let feedback = feedback.trim();
        Self::closed(ReviewAnswer {
            binding: review.binding.clone(),
            choice_id: choice.id.clone(),
            feedback: (!feedback.is_empty()).then(|| feedback.to_owned()),
        })
    }
}

/// Ordered terminal answers for a single live question request.
#[derive(Debug)]
pub struct AnswerDraft {
    request: QuestionRequest,
    answers: Vec<String>,
    available: usize,
}

impl AnswerDraft {
    /// Opens a draft at the first question.
    pub fn new(request: QuestionRequest) -> Self {
        let available = text_space(request.questions().len());
        Self {
            request,
            answers: Vec::new(),
            available,
        }
    }

    /// The displayed request, including any closed review.
    pub const fn request(&self) -> &QuestionRequest {
        &self.request
    }

    /// Position of the next question to display.
    pub fn answered(&self) -> usize {
        self.answers.len()
    }

    /// Maximum raw input for the next prompt. Escaping is checked on submission.
    pub fn input_limit(&self) -> usize {
        if self.request.review().is_some() {
            MAXIMUM_QUESTION_BYTES
        } else {
            self.available + 1
        }
    }

    /// Appends a line or returns the complete answer, draining the draft.
    /// Rejected input leaves the current prompt and earlier answers intact.
    pub fn push<'a>(&mut self, input: impl Into<Cow<'a, str>>) -> Result<Option<QuestionAnswer>> {
        let input = input.into();
        if self.request.review().is_some() {
            return QuestionAnswer::select_review(&self.request, &input).map(Some);
        }
        let questions = self.request.questions();
        let question = &questions[self.answers.len()];
        let text = suggestion(question, &input).unwrap_or(input);
        consume_text(&mut self.available, &text)?;
        self.answers.push(text.into_owned());
        if self.answers.len() < questions.len() {
            return Ok(None);
        }
        self.available = text_space(questions.len());
        Ok(Some(QuestionAnswer(std::sync::Arc::new(
            QuestionAnswerWire {
                review: None,
                answers: std::mem::take(&mut self.answers),
            },
        ))))
    }
}

fn suggestion<'a>(question: &'a Question, input: &str) -> Option<Cow<'a, str>> {
    let number = |s: &str| s.trim().parse::<usize>().ok()?.checked_sub(1);
    if !question.multi_select || !input.contains(',') {
        return Some(Cow::Borrowed(question.options.get(number(input)?)?));
    }
    let mut selected = vec![false; question.options.len()];
    for part in input.split(',') {
        *selected.get_mut(number(part)?)? = true;
    }
    Some(Cow::Owned(
        question
            .options
            .iter()
            .zip(selected)
            .filter_map(|(label, chosen)| chosen.then_some(label.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
    ))
}

// Reserve commas and one minimal nonempty JSON string per question.
fn text_space(count: usize) -> usize {
    MAXIMUM_QUESTION_BYTES - br#"{"review":null,"answers":[]}"#.len() - (count - 1) - count * 3
}
fn consume_text(available: &mut usize, text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(invalid("answer must be nonempty"));
    }
    let extra = bounded(&text)? - 3;
    *available = available
        .checked_sub(extra)
        .ok_or_else(|| invalid("question document exceeds 64 KiB"))?;
    Ok(())
}

/// Validates an opaque routing identity at a control boundary.
pub fn validate_identity(value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(invalid(
            "identity must contain 1..=256 bytes without control characters",
        ));
    }
    Ok(())
}

fn bounded(value: &impl Serialize) -> Result<usize> {
    rsi_meta_contract::write_bounded_compact_json(std::io::sink(), value, MAXIMUM_QUESTION_BYTES)
        .map_err(|_| invalid("question document exceeds 64 KiB"))
}

fn invalid(message: &str) -> QuestionError {
    QuestionError::Invalid(message.to_owned())
}

/// A broker-owned deadline paired with an immutable live request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Waiting<T> {
    /// Admitted request document.
    pub request: T,
    /// Display deadline in Unix milliseconds, absent when held.
    pub deadline_ms: Option<u64>,
}

impl<T> Waiting<T> {
    /// Compact JSON envelope bytes, excluding the request itself.
    pub fn framing_bytes(&self) -> usize {
        br#"{"request":,"deadline_ms":}"#.len()
            + self
                .deadline_ms
                .map_or(4, |ms| ms.checked_ilog10().unwrap_or(0) as usize + 1)
    }
}

/// Live question and hold state as seen by all connected clients.
pub type PendingQuestion = Waiting<QuestionRequest>;

/// A live interaction's routing fields. Request content remains with its broker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingIdentity {
    /// Index of the owning Session in the caller's sorted selection.
    pub session_index: usize,
    /// Turn that issued it.
    pub turn_id: String,
    /// Opaque identity to present to the same broker.
    pub id: String,
}

/// Coalesced payload-free changes for one bounded Session selection.
pub type PendingChanges = std::pin::Pin<Box<dyn futures_util::Stream<Item = ()> + Send>>;

/// Live provider and client controls. Brokers match answers to the exact pending request.
#[async_trait]
pub trait UserQuestions: std::fmt::Debug + Send + Sync + 'static {
    /// Waits for the first valid answer, expiry or cancellation.
    async fn ask(
        &self,
        request: QuestionRequest,
        cancellation: CancellationToken,
    ) -> Result<QuestionAnswer>;
    /// Lists live pending requests for one exact Session.
    async fn pending(&self, session_id: &str) -> Result<Vec<PendingQuestion>>;
    /// Stops the foreground deadline for one live question.
    async fn hold(&self, session_id: &str, request_id: &str) -> Result<bool>;
    /// Lists current routes for a sorted selection, in Session and request order.
    async fn pending_identities(&self, sessions: &[&str]) -> Result<Vec<PendingIdentity>>;
    /// Registers before snapshot collection; changes coalesce without a payload queue.
    fn watch_pending(&self, sessions: &[String]) -> Result<PendingChanges>;
    /// Settles or retries one answer; false means unavailable.
    async fn answer(
        &self,
        session_id: &str,
        request_id: &str,
        answer: QuestionAnswer,
    ) -> Result<bool>;
}

/// Typed process-local service marker.
#[derive(Debug)]
pub struct UserQuestionsContract;
impl LocalContract for UserQuestionsContract {
    const KEY: &'static str = "rsi.user-questions";
    type Service = dyn UserQuestions;
}

/// Closed question error taxonomy.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum QuestionError {
    /// Invalid or oversized input.
    #[error("invalid human question: {0}")]
    Invalid(String),
    /// Conflicting request identity or settled answer.
    #[error("human question identity or answer conflicts")]
    Conflict,
    /// Live broker capacity exhausted.
    #[error("human question capacity exhausted")]
    Capacity,
    /// The foreground deadline passed without an answer or hold.
    #[error("human question timed out")]
    TimedOut,
    /// Waiter or provider cancelled.
    #[error("human question cancelled")]
    Cancelled,
}

/// Question operation result.
pub type Result<T> = std::result::Result<T, QuestionError>;

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuestionRequestWire {
    #[serde(default)]
    review: Option<ClosedReview>,
    id: String,
    session_id: String,
    turn_id: String,
    questions: Vec<Question>,
}

impl TryFrom<QuestionRequestWire> for QuestionRequest {
    type Error = QuestionError;
    fn try_from(data: QuestionRequestWire) -> Result<Self> {
        for identity in [&data.id, &data.session_id, &data.turn_id] {
            validate_identity(identity)?;
        }
        validate_questions(&data.questions)?;
        if let Some(review) = &data.review {
            review.validate()?;
            if data.questions.len() != 1
                || !data.questions[0].options.is_empty()
                || data.questions[0].multi_select
            {
                return Err(invalid(
                    "closed review requires one display question without suggestions or multiple selection",
                ));
            }
        }
        let encoded_len = bounded(&data)?;
        Ok(Self {
            data: std::sync::Arc::new(data),
            encoded_len,
        })
    }
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuestionAnswerWire {
    #[serde(default)]
    review: Option<ReviewAnswer>,
    answers: Vec<String>,
}

impl TryFrom<QuestionAnswerWire> for QuestionAnswer {
    type Error = QuestionError;
    fn try_from(wire: QuestionAnswerWire) -> Result<Self> {
        if let Some(review) = &wire.review {
            if !wire.answers.is_empty() {
                return Err(invalid("review cannot contain ordinary answers"));
            }
            // Two 256-byte identities and 4 KiB of feedback fit even with 6x JSON escaping.
            review.validate()?;
        } else {
            if !(1..=3).contains(&wire.answers.len()) {
                return Err(invalid("expected one to three nonempty answers"));
            }
            let mut available = text_space(wire.answers.len());
            for text in &wire.answers {
                consume_text(&mut available, text)?;
            }
        }
        Ok(Self(std::sync::Arc::new(wire)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_length_includes_escaping_and_framing_at_the_exact_limit() {
        let request = |padding| {
            QuestionRequest::new(
                "id".into(),
                "session".into(),
                "turn".into(),
                vec![Question {
                    multi_select: false,
                    id: "one".into(),
                    prompt: format!("问题\n{}", "x".repeat(padding)),
                    options: vec!["\"".into()],
                }],
                None,
            )
        };
        let padding = MAXIMUM_QUESTION_BYTES - request(0).unwrap().encoded_len();
        let exact = request(padding).unwrap();
        let encoded = serde_json::to_vec(&exact).unwrap();
        assert_eq!(encoded.len(), MAXIMUM_QUESTION_BYTES);
        let decoded: QuestionRequest = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.encoded_len(), encoded.len());
        assert_eq!(decoded, exact);
        assert!(std::ptr::eq(exact.questions(), exact.clone().questions()));
        assert!(request(padding + 1).is_err());
        let mut too_long = serde_json::to_value(exact).unwrap();
        too_long["questions"][0]["prompt"] =
            format!("{}!", too_long["questions"][0]["prompt"].as_str().unwrap()).into();
        assert!(serde_json::from_value::<QuestionRequest>(too_long).is_err());
    }
    #[test]
    fn closed_review_requires_exact_binding_action_and_bounded_feedback() {
        let request = QuestionRequest::new(
            "review".into(),
            "session".into(),
            "turn".into(),
            vec![Question {
                multi_select: false,
                id: "plan".into(),
                prompt: "Exact saved plan".into(),
                options: vec![],
            }],
            Some(ClosedReview {
                binding: "plan-and-version".into(),
                choices: vec![
                    ReviewChoice {
                        id: "approve_execute".into(),
                        label: "Approve".into(),
                    },
                    ReviewChoice {
                        id: "decline".into(),
                        label: "Decline".into(),
                    },
                ],
            }),
        )
        .unwrap();
        let mut invalid = serde_json::to_value(&request).unwrap();
        invalid["questions"][0]["multi_select"] = true.into();
        assert!(serde_json::from_value::<QuestionRequest>(invalid).is_err());
        for input in ["yes", "approve_execute", "0", "3", ""] {
            assert!(QuestionAnswer::select_review(&request, input).is_err());
        }
        let answer = QuestionAnswer::select_review(&request, "1 please proceed").unwrap();
        assert_eq!(answer.review().unwrap().choice_id, "approve_execute");
        assert_eq!(
            answer.review().unwrap().feedback.as_deref(),
            Some("please proceed")
        );
        assert!(
            QuestionAnswer::text(vec!["Approve".into()])
                .unwrap()
                .validate_for(&request)
                .is_err()
        );
        let mut stale = answer.review().unwrap().clone();
        stale.binding = "old-plan".into();
        assert!(
            QuestionAnswer::closed(stale)
                .unwrap()
                .validate_for(&request)
                .is_err()
        );
        let mut unknown = answer.review().unwrap().clone();
        unknown.choice_id = "execute_other".into();
        assert!(
            QuestionAnswer::closed(unknown)
                .unwrap()
                .validate_for(&request)
                .is_err()
        );
        assert!(
            QuestionAnswer::select_review(&request, &format!("1 {}", "x".repeat(4097))).is_err()
        );
        let roundtrip: QuestionAnswer =
            serde_json::from_value(serde_json::to_value(&answer).unwrap()).unwrap();
        roundtrip.validate_for(&request).unwrap();
    }
    #[test]
    fn suggestions_allow_multiple_numbers_only_when_requested() {
        let mut q: Question =
            serde_json::from_str(r#"{"id":"which","prompt":"Pick","options":["a","b","c"]}"#)
                .unwrap();
        assert!(!q.multi_select);
        assert!(
            serde_json::to_value(&q)
                .unwrap()
                .get("multi_select")
                .is_none()
        );
        let mut draft = |multi_select| {
            q.multi_select = multi_select;
            AnswerDraft::new(
                QuestionRequest::new(
                    "q".into(),
                    "session".into(),
                    "turn".into(),
                    vec![q.clone()],
                    None,
                )
                .unwrap(),
            )
        };
        assert_eq!(
            draft(false).push("2,1").unwrap().unwrap().answers(),
            ["2,1"]
        );
        let mut multi = draft(true);
        for (input, expected) in [
            ("3,1, 3", "a\nc"),
            ("2", "b"),
            ("2,0", "2,0"),
            ("1,4", "1,4"),
            ("1,b", "1,b"),
        ] {
            assert_eq!(multi.push(input).unwrap().unwrap().answers(), [expected]);
        }
    }

    #[test]
    fn answer_draft_reserves_escaped_framing_and_accepts_the_exact_limit() {
        for count in 1..=3 {
            let questions = (0..count)
                .map(|i| Question {
                    multi_select: false,
                    id: i.to_string(),
                    prompt: "下一步？".into(),
                    options: vec!["x".into()],
                })
                .collect();
            let request = QuestionRequest::new(
                "id".into(),
                "session".into(),
                "turn".into(),
                questions,
                None,
            )
            .unwrap();
            let mut draft = AnswerDraft::new(request.clone());
            let mut answers = vec!["x".to_owned(); count];
            answers[0] = "问题\n\"\0".into();
            let wire = serde_json::json!({"review":null,"answers":answers});
            let padding = MAXIMUM_QUESTION_BYTES - serde_json::to_vec(&wire).unwrap().len();
            answers[0].push_str(&"x".repeat(padding + 1));
            assert!(QuestionAnswer::text(answers.clone()).is_err());
            assert!(draft.push(&answers[0]).is_err());
            assert_eq!(draft.answered(), 0);
            answers[0].pop();
            let mut reply = draft.push(&answers[0]).unwrap();
            for i in 1..count {
                assert!(reply.is_none());
                assert!(draft.push("too long").is_err());
                assert_eq!(draft.answered(), i);
                reply = draft.push("1").unwrap();
            }
            let reply = reply.unwrap();
            assert_eq!(reply.answers(), answers);
            reply.validate_for(&request).unwrap();
            assert!(std::ptr::eq(reply.answers(), reply.clone().answers()));
            let bytes = serde_json::to_vec(&reply).unwrap();
            assert_eq!(bytes.len(), MAXIMUM_QUESTION_BYTES);
            assert_eq!(
                serde_json::from_slice::<QuestionAnswer>(&bytes).unwrap(),
                reply
            );
        }
    }

    #[test]
    fn largest_review_fits_without_measuring_the_answer_document() {
        let value = QuestionAnswer::closed(ReviewAnswer {
            binding: "\\".repeat(256),
            choice_id: "\"".repeat(256),
            feedback: Some("\0".repeat(4096)),
        })
        .unwrap();
        assert!(serde_json::to_vec(&value).unwrap().len() < MAXIMUM_QUESTION_BYTES);
        let mut mixed = serde_json::to_value(value).unwrap();
        mixed["answers"] = serde_json::json!(["ordinary"]);
        assert!(serde_json::from_value::<QuestionAnswer>(mixed).is_err());
    }

    #[test]
    fn decoding_rejects_invalid_answer_and_request_documents() {
        for answers in [
            vec![],
            vec![String::new()],
            vec!["x".repeat(MAXIMUM_QUESTION_BYTES)],
            vec!["x".to_owned(); 4],
        ] {
            assert!(
                serde_json::from_value::<QuestionAnswer>(serde_json::json!({"answers":answers}))
                    .is_err()
            );
        }
        let valid = QuestionAnswer::text(vec!["one".into()]).unwrap();
        assert_eq!(
            serde_json::from_value::<QuestionAnswer>(serde_json::to_value(&valid).unwrap())
                .unwrap(),
            valid
        );
        assert!(serde_json::from_value::<QuestionRequest>(serde_json::json!({"id":"id","session_id":"session","turn_id":"turn","questions":[]})).is_err());
    }
}
