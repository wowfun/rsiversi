//! Independent, bounded live model observation.
use crate::{
    EffectId, ObservationRetention, ObservedModel, Result, SessionId, TurnId,
    observation::ModelObservationReservation,
};
use futures_util::Stream;
use rsi_agent_session_protocol::{
    ModelAttemptPrefix, ModelEventPurpose, ModelLiveRecord, ModelPrefixDecoder, SessionFact,
    SessionFactBody,
};
use serde::{Deserialize, Serialize};
use std::{fmt, pin::Pin};

/// Upper bound on pages in one multi-page live snapshot.
const MAXIMUM_LIVE_PAGES: usize = 512;

/// Terminal status of a transient attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelLiveStatus {
    /// Prefix may still grow.
    Streaming,
    /// Exact durable settlement sequence.
    Committed {
        /// Sequence after successful Store commit.
        fact_seq: u64,
    },
    /// Owner disappeared without a committed settlement.
    Abandoned,
}

/// Stable complete prefix at one revision, independent of durable observation cursors.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelLiveSnapshot {
    /// Exact Session.
    pub session_id: SessionId,
    /// Exact Turn.
    pub turn_id: TurnId,
    /// Exact attempt.
    pub effect_id: EffectId,
    /// Projection scope.
    pub purpose: ModelEventPurpose,
    /// Accepted Session Fact head at admission, before this attempt's settlement.
    pub after_seq: u64,
    /// Monotonic revision within this effect.
    pub revision: u64,
    /// Original events and timing.
    pub prefix: ModelAttemptPrefix,
    /// Durability or abandonment status.
    pub status: ModelLiveStatus,
}

impl ModelLiveSnapshot {
    /// Conservative encoded payload credit, including metadata.
    pub fn encoded_len(&self) -> usize {
        self.prefix.encoded_len() + 4096
    }
}

/// Coalesced model stream; slow readers resynchronize to a complete immutable prefix.
pub type ModelLiveStream = Pin<Box<dyn Stream<Item = Result<ObservedModel>> + Send + 'static>>;

/// Exclusive publisher for one Session's model attempt through settlement.
pub trait ModelAttemptLease: fmt::Debug + Send {
    /// Activates the clock after the exact `ModelStarted` has been committed.
    fn started(&mut self) -> Result<()>;
    /// Monotonic elapsed time derived from the Kernel's injected clock.
    fn elapsed_ms(&mut self) -> u64;
    /// Publishes the latest prefix, without affecting durable cursors.
    fn publish(&mut self, prefix: ModelAttemptPrefix) -> Result<()>;
    /// Verifies a sealed accepted settlement against the resident durable watermark.
    /// Ensure the settlement sequence is durable before calling, for example by
    /// awaiting [`TurnExecution::flush`](crate::TurnExecution::flush). This method
    /// neither flushes nor waits; an accepted but undurable settlement is rejected
    /// without committing the lease.
    fn committed(&mut self, receipt: &crate::PublishedFacts) -> Result<()>;
}

/// One bounded pure-JSON page from a stable live snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelLivePage {
    /// Exact Session.
    pub session_id: SessionId,
    /// Exact Turn.
    pub turn_id: TurnId,
    /// Exact attempt.
    pub effect_id: EffectId,
    /// Projection scope.
    pub purpose: ModelEventPurpose,
    /// Present only on the first page for this attempt on this connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    /// Immutable snapshot identity within the attempt.
    pub revision: u64,
    /// Zero-based page offset.
    pub index: usize,
    /// Exact prefix event count before this revision's delta.
    pub offset: u64,
    /// Number of pages, including an empty status-only snapshot's single page.
    pub count: usize,
    /// Number of original normalized events in the snapshot.
    pub events: u64,
    /// Complete canonical payload size reserved before decoding.
    pub encoded_bytes: usize,
    /// Snapshot status.
    pub status: ModelLiveStatus,
    /// Incremental packed UTF-8 JSON records for this page.
    #[serde(default)]
    pub records: Vec<ModelLiveRecord>,
}

impl ModelLiveSnapshot {
    /// Splits a frozen prefix into pure-JSON pages leaving framing headroom within 256 KiB.
    pub fn pages(&self) -> impl Iterator<Item = ModelLivePage> + '_ {
        self.pages_from(None)
    }

    fn pages_from(&self, previous: Option<u64>) -> impl Iterator<Item = ModelLivePage> + '_ {
        let events = self.prefix.event_count();
        let offset = previous.filter(|n| *n <= events).unwrap_or(0);
        let mut raw_pages = self.prefix.live_pages_after(offset);
        if raw_pages.is_empty() {
            raw_pages.push(Vec::new());
        }
        let count = raw_pages.len();
        raw_pages
            .into_iter()
            .enumerate()
            .map(move |(index, records)| ModelLivePage {
                session_id: self.session_id.clone(),
                turn_id: self.turn_id.clone(),
                effect_id: self.effect_id.clone(),
                purpose: self.purpose,
                revision: self.revision,
                after_seq: (previous.is_none() && index == 0).then_some(self.after_seq),
                index,
                offset,
                count,
                events,
                encoded_bytes: self.encoded_len(),
                status: self.status.clone(),
                records,
            })
    }
}

/// Per-connection delta cursor; stores identity and event count, never accumulated payload.
#[derive(Debug, Default)]
pub struct ModelLiveEncoder {
    last: Option<(SessionId, TurnId, EffectId, ModelEventPurpose, u64)>,
    committed: Option<u64>,
}

impl ModelLiveEncoder {
    /// Emits an initial prefix or only events appended since the last delivered revision.
    pub fn pages<'a>(
        &mut self,
        snapshot: &'a ModelLiveSnapshot,
    ) -> impl Iterator<Item = ModelLivePage> + 'a {
        let events = snapshot.prefix.event_count();
        self.committed = match snapshot.status {
            ModelLiveStatus::Committed { fact_seq } => Some(fact_seq),
            _ => None,
        };
        let previous = match &mut self.last {
            Some((session, turn, effect, purpose, previous))
                if *session == snapshot.session_id
                    && *turn == snapshot.turn_id
                    && *effect == snapshot.effect_id
                    && *purpose == snapshot.purpose =>
            {
                // Empty commit markers carry no new content and clear the receiver's decoder.
                let offset = *previous;
                if events != 0 || self.committed.is_none() {
                    *previous = events;
                }
                Some(offset)
            }
            _ => {
                self.last = Some((
                    snapshot.session_id.clone(),
                    snapshot.turn_id.clone(),
                    snapshot.effect_id.clone(),
                    snapshot.purpose,
                    events,
                ));
                None
            }
        };
        snapshot.pages_from(previous)
    }

    /// True only for a matching receipt after encoding its complete append-only prefix.
    /// The caller must finish delivering each revision before taking the next update.
    pub fn delivered(&self, target: &SessionId, fact: &SessionFact) -> bool {
        if self.committed != Some(fact.seq()) {
            return false;
        }
        let Some((session, turn, effect, scope, events)) = &self.last else {
            return false;
        };
        matches!(fact.body(),
            SessionFactBody::ModelAttemptSettled { turn_id, effect_id, purpose, attempt }
            if session == target && turn == turn_id && effect == effect_id
                && scope == purpose && *events == attempt.event_count())
    }
}

/// One bounded, ordered snapshot decode; incomplete EOF is a protocol failure.
#[derive(Debug, Default)]
pub struct ModelLiveDecoder {
    pending: Option<(ModelLivePage, u64, ModelObservationReservation)>,
    prefix: ModelPrefixDecoder,
    last: Option<ObservedModel>,
}

impl ModelLiveDecoder {
    /// Charge each revision to the observer's pool before accepting its first page.
    /// Discard the decoder on failure.
    pub fn push(
        &mut self,
        pool: &ObservationRetention,
        mut page: ModelLivePage,
    ) -> Result<Option<ObservedModel>> {
        let invalid = || crate::TurnError::Invalid("invalid live model snapshot pages".into());
        let records = std::mem::take(&mut page.records);
        if records.is_empty() && page.count != 1 {
            return Err(invalid());
        }
        let (mut header, after_seq, reservation) = if let Some((expected, after_seq, reservation)) =
            self.pending.take()
        {
            if page != expected {
                return Err(invalid());
            }
            (expected, after_seq, reservation)
        } else {
            if page.index != 0
                || page.revision == 0
                || page.count == 0
                || page.count > MAXIMUM_LIVE_PAGES
            {
                return Err(invalid());
            }
            let effect = self.last.as_ref().filter(|last| {
                last.session_id == page.session_id
                    && last.turn_id == page.turn_id
                    && last.effect_id == page.effect_id
            });
            if effect.is_some_and(|last| last.revision >= page.revision) {
                return Err(invalid());
            }
            let attempt = effect.filter(|last| last.purpose == page.purpose);
            let after_seq = match (attempt, page.after_seq.take()) {
                (Some(last), None) if last.status == ModelLiveStatus::Streaming => last.after_seq,
                (None, Some(seq)) => seq,
                _ => return Err(invalid()),
            };
            if matches!(page.status, ModelLiveStatus::Committed { fact_seq } if fact_seq <= after_seq)
            {
                return Err(invalid());
            }
            if attempt.is_none() || (page.events == 0 && page.status != ModelLiveStatus::Streaming)
            {
                if page.offset != 0 {
                    return Err(invalid());
                }
                self.prefix = ModelPrefixDecoder::default();
            } else if page.offset != self.prefix.event_count() {
                return Err(invalid());
            }
            let reservation = pool.reserve_model_decode(page.encoded_bytes)?;
            (page, after_seq, reservation)
        };

        self.prefix
            .append(records, header.encoded_bytes)
            .map_err(|_| invalid())?;
        header.index += 1;
        if header.index < header.count {
            self.pending = Some((header, after_seq, reservation));
            return Ok(None);
        }
        let snapshot = reservation.retain(ModelLiveSnapshot {
            session_id: header.session_id,
            turn_id: header.turn_id,
            effect_id: header.effect_id,
            purpose: header.purpose,
            after_seq,
            revision: header.revision,
            prefix: self.prefix.prefix(header.events).map_err(|_| invalid())?,
            status: header.status,
        })?;
        self.last = Some(snapshot.clone());
        Ok(Some(snapshot))
    }

    /// Verifies EOF did not cut a multi-page snapshot in half.
    pub fn finish(&self) -> Result<()> {
        if self.pending.is_some() {
            Err(crate::TurnError::Invalid(
                "incomplete live model snapshot".into(),
            ))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::ModelAttemptBuilder;
    use rsi_ai_protocol::{ContentDelta, ContentStart, LanguageEvent};

    fn snapshot() -> ModelLiveSnapshot {
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        for i in 1..=10 {
            builder
                .push(
                    i,
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("界".repeat(30_000)),
                    },
                )
                .unwrap();
        }
        with_prefix(builder.prefix())
    }

    fn with_prefix(prefix: ModelAttemptPrefix) -> ModelLiveSnapshot {
        ModelLiveSnapshot {
            session_id: SessionId::new("session").unwrap(),
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("effect").unwrap(),
            purpose: ModelEventPurpose::Conversation,
            after_seq: 7,
            revision: 3,
            prefix,
            status: ModelLiveStatus::Streaming,
        }
    }

    #[test]
    fn full_provider_replay_fits_live_pages_on_append_and_reconnect() {
        use rsi_ai_protocol::{FinishReason, ProviderExtension};

        let pool = ObservationRetention::default();

        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        builder
            .push(1, LanguageEvent::ContentFinished { index: 0 })
            .unwrap();
        let mut value = with_prefix(builder.prefix());
        let mut encoder = ModelLiveEncoder::default();
        let mut decoder = ModelLiveDecoder::default();
        let first = encoder.pages(&value).next().unwrap();
        assert_eq!(decoder.push(&pool, first).unwrap().as_deref(), Some(&value));

        let replay = ProviderExtension::new(
            "fixture",
            1,
            serde_json::Value::String("x".repeat(256 * 1024 - 64)),
        )
        .unwrap();
        let final_event = LanguageEvent::Finished {
            reason: FinishReason::Stop,
            replay: Some(replay),
        };
        assert!(serde_json::to_vec(&final_event).unwrap().len() > 256 * 1024);
        builder.push(2, final_event).unwrap();
        value.prefix = builder.prefix();
        value.revision += 1;
        for (mut tx, mut rx, offset) in [
            (encoder, decoder, 2),
            (ModelLiveEncoder::default(), ModelLiveDecoder::default(), 0),
        ] {
            let pages = tx.pages(&value).collect::<Vec<_>>();
            assert!(pages.len() > 1);
            for page in pages {
                assert_eq!(page.offset, offset);
                let last = page.index + 1 == page.count;
                let bytes = serde_json::to_vec(&page).unwrap();
                assert!(bytes.len() <= 256 * 1024);
                let restored = rx
                    .push(&pool, serde_json::from_slice(&bytes).unwrap())
                    .unwrap();
                assert_eq!(restored.as_deref(), last.then_some(&value));
            }
        }
    }

    #[test]
    fn delta_pages_are_linear_resumable_and_reject_rewrites() {
        let pool = ObservationRetention::default();
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let mut value = with_prefix(builder.prefix());
        let mut encoder = ModelLiveEncoder::default();
        let mut decoder = ModelLiveDecoder::default();
        let mut transferred_records = 0_usize;
        for revision in 1..=160 {
            builder
                .push(
                    revision,
                    LanguageEvent::ContentDelta {
                        index: 0,
                        delta: ContentDelta::Text("界🦀".repeat(1_000)),
                    },
                )
                .unwrap();
            value.revision = revision;
            value.prefix = builder.prefix();
            let mut restored = None;
            for page in encoder.pages(&value) {
                transferred_records += page.records.len();
                assert!(serde_json::to_vec(&page).unwrap().len() < 256 * 1024);
                restored = decoder.push(&pool, page).unwrap();
            }
            assert_eq!(*restored.unwrap(), value);
        }
        // Only the initial event + 160 incremental single-record delta pushes were sent.
        assert_eq!(transferred_records, 161);
        let mut reconnected = ModelLiveDecoder::default();
        let mut restored = None;
        for page in ModelLiveEncoder::default().pages(&value) {
            assert!(serde_json::to_vec(&page).unwrap().len() < 256 * 1024);
            restored = reconnected.push(&pool, page).unwrap();
        }
        assert_eq!(*restored.unwrap(), value);
        let mut rewrite = value.pages().next().unwrap();
        rewrite.revision += 1;
        assert!(decoder.push(&pool, rewrite).is_err());
        value.revision += 1;
        value.prefix = ModelAttemptPrefix::default();
        value.status = ModelLiveStatus::Committed { fact_seq: 42 };
        let page = encoder.pages(&value).next().unwrap();
        assert_eq!(*reconnected.push(&pool, page).unwrap().unwrap(), value);
    }

    #[test]
    fn every_part_of_the_attempt_identity_restarts_the_live_cursor() {
        use ModelEventPurpose::{ContextCompaction, Conversation};

        let pool = ObservationRetention::default();
        let mut builder = ModelAttemptBuilder::new();
        builder
            .push(
                0,
                LanguageEvent::ContentStarted {
                    index: 0,
                    content: ContentStart::Text,
                },
            )
            .unwrap();
        let mut value = with_prefix(builder.prefix());
        let mut encoder = ModelLiveEncoder::default();
        let mut decoder = ModelLiveDecoder::default();
        for (session, turn, effect, purpose, revision) in [
            ("a", "a", "a", Conversation, 1),
            ("b", "a", "a", Conversation, 1),
            ("b", "b", "a", Conversation, 1),
            ("b", "b", "b", Conversation, 1),
            ("b", "b", "b", ContextCompaction, 3),
        ] {
            value.session_id = SessionId::new(session).unwrap();
            value.turn_id = TurnId::new(turn).unwrap();
            value.effect_id = EffectId::new(effect).unwrap();
            value.purpose = purpose;
            value.revision = revision;
            value.status = ModelLiveStatus::Streaming;
            let page = encoder.pages(&value).next().unwrap();
            assert_eq!(page.offset, 0);
            assert_eq!(page.after_seq, Some(value.after_seq));
            assert_eq!(decoder.push(&pool, page).unwrap().as_deref(), Some(&value));

            value.revision += 1;
            value.status = ModelLiveStatus::Abandoned;
            let page = encoder.pages(&value).next().unwrap();
            assert_eq!(page.offset, 1);
            assert_eq!(page.after_seq, None);
            assert_eq!(decoder.push(&pool, page).unwrap().as_deref(), Some(&value));
        }
        value.revision += 1;
        assert!(
            decoder
                .push(&pool, encoder.pages(&value).next().unwrap())
                .is_err()
        );
    }

    #[test]
    fn a_connection_binds_one_fact_head_before_settlement() {
        let pool = ObservationRetention::default();
        let value = snapshot();
        let pages = value.pages().collect::<Vec<_>>();
        assert!(pages.len() > 1);
        for (i, page) in pages.iter().enumerate() {
            assert_eq!(page.after_seq, (i == 0).then_some(value.after_seq));
            assert_eq!(
                serde_json::to_value(page)
                    .unwrap()
                    .get("after_seq")
                    .is_some(),
                i == 0
            );
        }
        let mut first = pages[0].clone();
        first.after_seq = None;
        assert!(ModelLiveDecoder::default().push(&pool, first).is_err());
        let mut decoder = ModelLiveDecoder::default();
        assert!(decoder.push(&pool, pages[0].clone()).unwrap().is_none());
        let mut second = pages[1].clone();
        second.after_seq = Some(value.after_seq);
        assert!(decoder.push(&pool, second).is_err());
        let mut committed = pages[0].clone();
        committed.status = ModelLiveStatus::Committed {
            fact_seq: value.after_seq,
        };
        assert!(ModelLiveDecoder::default().push(&pool, committed).is_err());
        assert_eq!(pool.retained_bytes(), 0);
    }

    #[test]
    fn pages_are_bounded_stable_and_lossless() {
        let pool = ObservationRetention::default();
        let original = snapshot();
        let mut decoder = ModelLiveDecoder::default();
        let mut restored = None;
        for page in original.pages() {
            assert!(serde_json::to_vec(&page).unwrap().len() < 256 * 1024);
            restored = decoder.push(&pool, page).unwrap();
        }
        assert_eq!(*restored.unwrap(), original);
        decoder.finish().unwrap();
    }

    #[test]
    fn rejects_gap_mixed_snapshot_false_count_and_incomplete_eof() {
        let pool = ObservationRetention::default();
        let original = snapshot();
        let mut pages = original.pages().collect::<Vec<_>>();
        assert!(pages.len() > 2);
        assert!(
            ModelLiveDecoder::default()
                .push(&pool, pages[1].clone())
                .is_err()
        );
        let mut decoder = ModelLiveDecoder::default();
        assert!(decoder.push(&pool, pages[0].clone()).unwrap().is_none());
        assert!(decoder.finish().is_err());
        pages[1].revision += 1;
        assert!(decoder.push(&pool, pages[1].clone()).is_err());
        let mut decoder = ModelLiveDecoder::default();
        let mut result = Ok(None);
        for mut page in original.pages() {
            page.events += 1;
            result = decoder.push(&pool, page);
            if result.is_err() {
                break;
            }
        }
        assert!(result.is_err());
    }

    #[test]
    fn observer_decode_capacity_follows_final_clone() {
        let value = snapshot();
        let pool = crate::ObservationRetention::default();
        let bytes = value.encoded_len();
        let mut decoder = ModelLiveDecoder::default();
        let mut pages = value.pages();
        assert!(
            decoder
                .push(&pool, pages.next().unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(pool.retained_bytes(), bytes);
        let observed = pages
            .find_map(|page| decoder.push(&pool, page).unwrap())
            .unwrap();
        assert_eq!(*observed, value);
        drop(decoder);
        let clone = observed.clone();
        drop(observed);
        assert_eq!(pool.retained_bytes(), bytes);
        drop(clone);
        assert_eq!(pool.retained_bytes(), 0);
    }
}
