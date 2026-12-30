use super::{Arc, PendingApproval, PendingQuestion, PendingResponse, Result, SessionError, fmt};
use serde::Serialize;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{Mutex, MutexGuard};

const MAXIMUM_BYTES: usize = 64 * 1024 * 1024;
const COLLECTION_BYTES: usize =
    32 * 1024 * 1024 + 64 * 1024 + rsi_agent_turn_protocol::MAXIMUM_RESPONSE_PROMPT_BYTES;
/// Maximum live approvals in a Host or Session projection.
pub const MAXIMUM_PENDING_APPROVALS: usize = 1024;
/// Aggregate compact request bytes, excluding the deadlines and array framing.
pub const MAXIMUM_PENDING_APPROVAL_BYTES: usize = 16 * 1024 * 1024;
const MAXIMUM_QUESTIONS: usize = 256;

/// Live snapshots whose payload reservation follows the final retained clone.
pub type InteractionStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<InteractionSnapshot>> + Send>>;

/// Aggregate ownership of retained snapshots for one Session application/decoder.
#[derive(Clone, Debug, Default)]
pub struct InteractionRetention(Arc<Pool>);

#[derive(Debug, Default)]
struct Pool {
    bytes: AtomicUsize,
    collection: Mutex<()>,
}

struct Reservation {
    pool: InteractionRetention,
    bytes: usize,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.pool.0.bytes.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}
impl Reservation {
    fn shrink(&mut self, bytes: usize) {
        assert!(bytes <= self.bytes, "snapshot was bounded before admission");
        self.pool
            .0
            .bytes
            .fetch_sub(self.bytes - bytes, Ordering::AcqRel);
        self.bytes = bytes;
    }
}

#[derive(Debug, PartialEq, Serialize)]
struct SnapshotData {
    approvals: Vec<PendingApproval>,
    questions: Vec<PendingQuestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response: Option<PendingResponse>,
}
struct RetainedSnapshot {
    data: SnapshotData,
    _reservation: Reservation,
}

/// Immutable complete live baseline; clones share the payload and its byte lease.
#[derive(Clone, Default)]
pub struct InteractionSnapshot(Option<Arc<RetainedSnapshot>>);
impl fmt::Debug for InteractionSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.data().fmt(f)
    }
}
impl PartialEq for InteractionSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.data() == other.data()
    }
}
impl Serialize for InteractionSnapshot {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.data().serialize(serializer)
    }
}
impl InteractionSnapshot {
    fn data(&self) -> &SnapshotData {
        static EMPTY: SnapshotData = SnapshotData {
            approvals: Vec::new(),
            questions: Vec::new(),
            response: None,
        };
        self.0.as_deref().map_or(&EMPTY, |retained| &retained.data)
    }

    /// Owner-only choice for one model response.
    pub fn response(&self) -> Option<&PendingResponse> {
        self.data().response.as_ref()
    }
    /// Whether there are no pending interactions.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Current pending approvals throughout the attached root's tree.
    pub fn approvals(&self) -> &[PendingApproval] {
        &self.data().approvals
    }
    /// Current pending human questions for the attached root.
    pub fn questions(&self) -> &[PendingQuestion] {
        &self.data().questions
    }
}

impl InteractionRetention {
    /// Canonical bytes held by all issued snapshot clones.
    pub fn retained_bytes(&self) -> usize {
        self.0.bytes.load(Ordering::Acquire)
    }

    fn reserve(&self, bytes: usize) -> Result<Reservation> {
        self.0
            .bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current
                    .checked_add(bytes)
                    .filter(|total| *total <= MAXIMUM_BYTES)
            })
            .map_err(|_| SessionError::Capacity)?;
        Ok(Reservation {
            pool: self.clone(),
            bytes,
        })
    }

    /// Validates and retains a decoded snapshot before releasing transport admission.
    pub fn retain(
        &self,
        approvals: Vec<PendingApproval>,
        questions: Vec<PendingQuestion>,
        response: Option<PendingResponse>,
    ) -> Result<InteractionSnapshot> {
        SnapshotData {
            approvals,
            questions,
            response,
        }
        .retain(|bytes| self.reserve(bytes))
    }
}

impl SnapshotData {
    fn retain(
        self,
        reserve: impl FnOnce(usize) -> Result<Reservation>,
    ) -> Result<InteractionSnapshot> {
        if self.approvals.is_empty() && self.questions.is_empty() && self.response.is_none() {
            return Ok(InteractionSnapshot::default());
        }
        let reservation = reserve(validate_snapshot(&self)?)?;
        Ok(InteractionSnapshot(Some(Arc::new(RetainedSnapshot {
            data: self,
            _reservation: reservation,
        }))))
    }
}

/// Checks routing uniqueness and aggregate limits for a pending approval list.
/// Returns its compact JSON size, including the array and waiting metadata.
pub fn pending_approval_bytes(approvals: &[PendingApproval]) -> Result<usize> {
    if approvals.len() > MAXIMUM_PENDING_APPROVALS {
        return Err(SessionError::Invalid(
            "approval count exceeds its bound".into(),
        ));
    }
    let mut bytes = 0_usize;
    let mut framing = 2 + approvals.len().saturating_sub(1);
    let mut identities = std::collections::BTreeSet::new();
    for item in approvals {
        let request = &item.request;
        framing += item.framing_bytes();
        bytes = bytes
            .checked_add(request.encoded_len())
            .filter(|total| *total <= MAXIMUM_PENDING_APPROVAL_BYTES)
            .ok_or_else(|| SessionError::Invalid("approval snapshot exceeds byte bound".into()))?;
        if !identities.insert((request.subject().session_id(), request.id())) {
            return Err(SessionError::Invalid("duplicate approval tuple".into()));
        }
    }
    Ok(bytes + framing)
}

fn validate_snapshot(data: &SnapshotData) -> Result<usize> {
    if data.questions.len() > MAXIMUM_QUESTIONS {
        return Err(SessionError::Invalid(
            "question count exceeds its bound".into(),
        ));
    }
    let mut identities = std::collections::BTreeSet::new();
    // At most 16 MiB of each request type, plus object and array framing.
    let mut bytes = pending_approval_bytes(&data.approvals)?
        + br#"{"approvals":,"questions":[]}"#.len()
        + data.questions.len().saturating_sub(1);
    for item in &data.questions {
        let request = &item.request;
        bytes += item.framing_bytes();
        if !identities.insert((request.session_id(), request.id())) {
            return Err(SessionError::Invalid("duplicate question tuple".into()));
        }
        bytes += request.encoded_len();
    }
    if let Some(choice) = &data.response {
        if choice.request.calls.is_empty() || choice.deadline_ms.is_none() {
            return Err(SessionError::Invalid("invalid response choice".into()));
        }
        bytes += br#","response":"#.len()
            + choice.framing_bytes()
            + rsi_api_protocol::measure_json(
                choice.request.as_ref(),
                rsi_agent_turn_protocol::MAXIMUM_RESPONSE_PROMPT_BYTES,
            )
            .map_err(|_| SessionError::Invalid("response choice exceeds its bound".into()))?;
    }
    Ok(bytes)
}

/// Pre-admitted collection budget released unless completed into a snapshot.
pub struct InteractionCollection<'a> {
    reservation: Reservation,
    _guard: MutexGuard<'a, ()>,
}
impl fmt::Debug for InteractionCollection<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InteractionCollection")
            .finish_non_exhaustive()
    }
}
impl InteractionCollection<'_> {
    /// Validates the complete collected payload and transfers its exact lease.
    pub fn retain(
        mut self,
        approvals: Vec<PendingApproval>,
        questions: Vec<PendingQuestion>,
        response: Option<PendingResponse>,
    ) -> Result<InteractionSnapshot> {
        SnapshotData {
            approvals,
            questions,
            response,
        }
        .retain(|bytes| {
            self.reservation.shrink(bytes);
            Ok(self.reservation)
        })
    }
}
impl InteractionRetention {
    /// Waits for the current collector to release its estimate before reserving for the next.
    pub async fn reserve_collection(&self) -> Result<InteractionCollection<'_>> {
        let guard = self.0.collection.lock().await;
        Ok(InteractionCollection {
            reservation: self.reserve(COLLECTION_BYTES)?,
            _guard: guard,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        InteractionRetention, MAXIMUM_BYTES, PendingApproval, PendingQuestion, SessionError,
    };
    use rsi_approval_protocol::{ApprovalRequest, ApprovalSubject};
    use rsi_user_questions_protocol::QuestionRequest;

    fn approval(index: usize) -> PendingApproval {
        approval_with_reason(index, "test".into())
    }
    fn approval_with_reason(index: usize, reason: String) -> PendingApproval {
        PendingApproval {
            deadline_ms: Some(u64::MAX),
            request: ApprovalRequest::new(
                ApprovalSubject::new("session", "turn", "effect").unwrap(),
                format!("approval-{index}"),
                "write".into(),
                reason,
                None,
            )
            .unwrap(),
        }
    }
    fn question(index: usize, bytes: usize) -> PendingQuestion {
        PendingQuestion {
            deadline_ms: None,
            request: QuestionRequest::new(
                format!("question-{index}"),
                "session".into(),
                "turn".into(),
                vec![rsi_user_questions_protocol::Question {
                    multi_select: false,
                    id: "choice".into(),
                    prompt: "x".repeat(bytes),
                    options: Vec::new(),
                }],
                None,
            )
            .unwrap(),
        }
    }

    #[test]
    fn approval_and_question_counts_have_independent_full_capacity() {
        let pool = InteractionRetention::default();
        let snapshot = pool
            .retain(
                (0..1024).map(approval).collect(),
                (0..256).map(|index| question(index, 1)).collect(),
                None,
            )
            .unwrap();
        assert_eq!(
            snapshot.approvals().len() + snapshot.questions().len(),
            1280
        );
        let before = pool.retained_bytes();
        assert!(
            pool.retain((0..1025).map(approval).collect(), Vec::new(), None)
                .is_err()
        );
        assert!(
            pool.retain(
                Vec::new(),
                (0..257).map(|index| question(index, 1)).collect(),
                None
            )
            .is_err()
        );
        assert_eq!(pool.retained_bytes(), before);
        drop(snapshot);
        assert_eq!(pool.retained_bytes(), 0);
    }

    #[test]
    fn snapshot_charge_matches_wire_for_empty_single_and_mixed_lists() {
        for a in [0, 1, 3] {
            for q in [0, 1, 3] {
                let data = super::SnapshotData {
                    approvals: (0..a)
                        .map(|i| approval_with_reason(i, "test确认？\n\"".into()))
                        .collect(),
                    response: None,
                    questions: (0..q).map(|i| question(i, 4)).collect(),
                };
                assert_eq!(
                    super::validate_snapshot(&data).unwrap(),
                    serde_json::to_vec(&data).unwrap().len()
                );
            }
        }
    }

    #[test]
    fn maximum_valid_snapshot_fits_the_collection_reservation() {
        let approvals = (0..1024)
            .map(|index| {
                let padding = 16 * 1024 - approval(index).request.encoded_len();
                let reason = format!(
                    "test{}{}",
                    "\0".repeat(padding / 6),
                    "x".repeat(padding % 6)
                );
                let value = approval_with_reason(index, reason);
                assert_eq!(value.request.encoded_len(), 16 * 1024);
                value
            })
            .collect();
        let questions = (0..256)
            .map(|index| {
                let padding = rsi_user_questions_protocol::MAXIMUM_QUESTION_BYTES
                    - question(index, 1).request.encoded_len();
                let value = question(index, 1 + padding);
                assert_eq!(serde_json::to_vec(&value.request).unwrap().len(), 64 * 1024);
                value
            })
            .collect();
        let data = super::SnapshotData {
            approvals,
            questions,
            response: None,
        };
        let size = super::validate_snapshot(&data).unwrap();
        assert_eq!(size, serde_json::to_vec(&data).unwrap().len());
        assert!(size <= super::COLLECTION_BYTES);
        let pool = InteractionRetention::default();
        let mut reservation = pool.reserve(super::COLLECTION_BYTES).unwrap();
        reservation.shrink(size);
        assert_eq!(pool.retained_bytes(), size);
        drop(reservation);
        assert_eq!(pool.retained_bytes(), 0);
    }

    #[tokio::test]
    async fn empty_snapshots_have_no_retained_charge() {
        let pool = InteractionRetention::default();
        let collected = pool
            .reserve_collection()
            .await
            .unwrap()
            .retain(vec![], vec![], None)
            .unwrap();
        assert_eq!(
            serde_json::to_string(&collected).unwrap(),
            r#"{"approvals":[],"questions":[]}"#
        );
        assert_eq!(pool.retained_bytes(), 0);
        let _full = pool.reserve(MAXIMUM_BYTES).unwrap();
        assert_eq!(pool.retain(vec![], vec![], None).unwrap(), collected);
        assert!(matches!(
            pool.retain(vec![approval(0)], vec![], None),
            Err(SessionError::Capacity)
        ));
    }

    #[tokio::test]
    async fn cancelling_a_collection_releases_its_estimate_but_keeps_retained_bytes_charged() {
        let pool = InteractionRetention::default();
        let collecting = pool.reserve_collection().await.unwrap();
        let mut waiting = std::pin::pin!(pool.reserve_collection());
        assert!(futures_util::poll!(&mut waiting).is_pending());
        drop(collecting);
        let snapshot = waiting
            .await
            .unwrap()
            .retain(vec![approval(0)], vec![], None)
            .unwrap();
        let charge = pool.retained_bytes();
        let other = pool.reserve(MAXIMUM_BYTES - charge).unwrap();
        assert!(matches!(
            pool.reserve_collection().await,
            Err(SessionError::Capacity)
        ));
        drop(other);
        assert_eq!(pool.retained_bytes(), charge);
        drop(snapshot);
        assert_eq!(pool.retained_bytes(), 0);
    }

    #[test]
    fn snapshot_capacity_is_atomic_and_follows_the_last_clone() {
        let pool = InteractionRetention::default();
        let make = || (0..256).map(|index| question(index, 63_000)).collect();
        let mut retained = Vec::new();
        for _ in 0..4 {
            retained.push(pool.retain(Vec::new(), make(), None).unwrap());
        }
        let bytes = pool.retained_bytes();
        assert!(bytes <= MAXIMUM_BYTES);
        assert!(matches!(
            pool.retain(Vec::new(), make(), None),
            Err(SessionError::Capacity)
        ));
        assert_eq!(pool.retained_bytes(), bytes);
        let last = retained.pop().unwrap();
        let clone = last.clone();
        drop(last);
        assert_eq!(pool.retained_bytes(), bytes);
        assert!(matches!(
            pool.retain(Vec::new(), make(), None),
            Err(SessionError::Capacity)
        ));
        drop(clone);
        let replacement = pool.retain(Vec::new(), make(), None).unwrap();
        drop(replacement);
        drop(retained);
        assert_eq!(pool.retained_bytes(), 0);
    }
}
