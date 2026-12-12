//! Independent, bounded live model observation.
use crate::{EffectId, ObservedModel, Result, SessionId, TurnId};
use futures_util::Stream;
use rsi_agent_session_protocol::{
    ModelAttemptPrefix, ModelEventPurpose, ModelLiveRecord, ModelPrefixDecoder,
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
        self.pages_from(0)
    }

    fn pages_from(&self, offset: u64) -> impl Iterator<Item = ModelLivePage> + '_ {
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
                index,
                offset,
                count,
                events: self.prefix.event_count(),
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
}

impl ModelLiveEncoder {
    /// Emits an initial prefix or only events appended since the last delivered revision.
    pub fn pages<'a>(
        &mut self,
        snapshot: &'a ModelLiveSnapshot,
    ) -> impl Iterator<Item = ModelLivePage> + 'a {
        let identity = (
            snapshot.session_id.clone(),
            snapshot.turn_id.clone(),
            snapshot.effect_id.clone(),
            snapshot.purpose,
        );
        let events = snapshot.prefix.event_count();
        let offset = self
            .last
            .as_ref()
            .filter(|(session, turn, effect, purpose, count)| {
                (&identity.0, &identity.1, &identity.2, identity.3)
                    == (session, turn, effect, *purpose)
                    && *count <= events
            })
            .map_or(0, |last| last.4);
        self.last = Some((identity.0, identity.1, identity.2, identity.3, events));
        snapshot.pages_from(offset)
    }
}

/// One bounded, ordered snapshot decode; incomplete EOF is a protocol failure.
#[derive(Debug, Default)]
pub struct ModelLiveDecoder {
    header: Option<ModelLivePage>,
    pages: usize,
    prefix: ModelPrefixDecoder,
    last: Option<(
        SessionId,
        TurnId,
        EffectId,
        ModelEventPurpose,
        u64,
        ModelLiveStatus,
    )>,
}

impl ModelLiveDecoder {
    /// Receives one pure-JSON page without mixing effects or revisions.
    pub fn push(&mut self, mut page: ModelLivePage) -> Result<Option<ModelLiveSnapshot>> {
        let invalid = || crate::TurnError::Invalid("invalid live model snapshot pages".into());
        if page.revision == 0
            || page.count == 0
            || page.count > MAXIMUM_LIVE_PAGES
            || page.index != self.pages
            || page.encoded_bytes > 32 * 1024 * 1024 + 4096
            || matches!(page.status, ModelLiveStatus::Committed { fact_seq: 0 })
        {
            return Err(invalid());
        }
        if page.index == 0 {
            let same = self
                .last
                .as_ref()
                .is_some_and(|(session, turn, effect, purpose, _, _)| {
                    (session, turn, effect, *purpose)
                        == (
                            &page.session_id,
                            &page.turn_id,
                            &page.effect_id,
                            page.purpose,
                        )
                });
            if same
                && self.last.as_ref().is_some_and(|last| {
                    last.4 >= page.revision || last.5 != ModelLiveStatus::Streaming
                })
            {
                return Err(invalid());
            }
            let reset = !same || (page.events == 0 && page.status != ModelLiveStatus::Streaming);
            if reset {
                if page.offset != 0 {
                    return Err(invalid());
                }
                self.prefix = ModelPrefixDecoder::default();
            } else if page.offset != self.prefix.event_count() {
                return Err(invalid());
            }
        }
        let records = std::mem::take(&mut page.records);
        page.index = 0;
        if self.header.as_ref().is_some_and(|header| header != &page) {
            return Err(invalid());
        }
        let header = self.header.get_or_insert(page);
        if records.is_empty() && header.count != 1 {
            return Err(invalid());
        }
        self.prefix
            .append(records, header.encoded_bytes)
            .map_err(|_| invalid())?;
        self.pages += 1;
        if self.pages != header.count {
            return Ok(None);
        }
        let header = self.header.take().ok_or_else(invalid)?;
        self.pages = 0;
        let prefix = self.prefix.prefix(header.events).map_err(|_| invalid())?;
        let snapshot = ModelLiveSnapshot {
            session_id: header.session_id,
            turn_id: header.turn_id,
            effect_id: header.effect_id,
            purpose: header.purpose,
            revision: header.revision,
            prefix,
            status: header.status,
        };
        if snapshot.encoded_len() != header.encoded_bytes {
            return Err(invalid());
        }
        self.last = Some((
            snapshot.session_id.clone(),
            snapshot.turn_id.clone(),
            snapshot.effect_id.clone(),
            snapshot.purpose,
            snapshot.revision,
            snapshot.status.clone(),
        ));
        Ok(Some(snapshot))
    }

    /// Verifies EOF did not cut a multi-page snapshot in half.
    pub fn finish(&self) -> Result<()> {
        if self.header.is_some() {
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
        ModelLiveSnapshot {
            session_id: SessionId::new("session").unwrap(),
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new("effect").unwrap(),
            purpose: ModelEventPurpose::Conversation,
            revision: 3,
            prefix: builder.prefix(),
            status: ModelLiveStatus::Streaming,
        }
    }

    #[test]
    fn full_provider_replay_fits_live_pages_on_append_and_reconnect() {
        use rsi_ai_protocol::{FinishReason, ProviderExtension};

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
        let mut value = ModelLiveSnapshot {
            prefix: builder.prefix(),
            ..snapshot()
        };
        let mut encoder = ModelLiveEncoder::default();
        let mut decoder = ModelLiveDecoder::default();
        let first = encoder.pages(&value).next().unwrap();
        assert_eq!(decoder.push(first).unwrap().as_ref(), Some(&value));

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
                let restored = rx.push(serde_json::from_slice(&bytes).unwrap()).unwrap();
                assert_eq!(restored.as_ref(), last.then_some(&value));
            }
        }
    }

    #[test]
    fn delta_pages_are_linear_resumable_and_reject_rewrites() {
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
        let mut value = snapshot();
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
                restored = decoder.push(page).unwrap();
            }
            assert_eq!(restored.unwrap(), value);
        }
        // Only the initial event + 160 incremental single-record delta pushes were sent.
        assert_eq!(transferred_records, 161);
        let mut reconnected = ModelLiveDecoder::default();
        let mut restored = None;
        for page in ModelLiveEncoder::default().pages(&value) {
            assert!(serde_json::to_vec(&page).unwrap().len() < 256 * 1024);
            restored = reconnected.push(page).unwrap();
        }
        assert_eq!(restored.unwrap(), value);
        let mut rewrite = value.pages().next().unwrap();
        rewrite.revision += 1;
        assert!(decoder.push(rewrite).is_err());
        value.revision += 1;
        value.prefix = ModelAttemptPrefix::default();
        value.status = ModelLiveStatus::Committed { fact_seq: 42 };
        let page = encoder.pages(&value).next().unwrap();
        assert_eq!(reconnected.push(page).unwrap().unwrap(), value);
    }

    #[test]
    fn pages_are_bounded_stable_and_lossless() {
        let original = snapshot();
        let mut decoder = ModelLiveDecoder::default();
        let mut restored = None;
        for page in original.pages() {
            assert!(serde_json::to_vec(&page).unwrap().len() < 256 * 1024);
            restored = decoder.push(page).unwrap();
        }
        assert_eq!(restored.unwrap(), original);
        decoder.finish().unwrap();
    }

    #[test]
    fn rejects_gap_mixed_snapshot_false_count_and_incomplete_eof() {
        let original = snapshot();
        let mut pages = original.pages().collect::<Vec<_>>();
        assert!(pages.len() > 2);
        assert!(ModelLiveDecoder::default().push(pages[1].clone()).is_err());
        let mut decoder = ModelLiveDecoder::default();
        assert!(decoder.push(pages[0].clone()).unwrap().is_none());
        assert!(decoder.finish().is_err());
        pages[1].revision += 1;
        assert!(decoder.push(pages[1].clone()).is_err());
        let mut decoder = ModelLiveDecoder::default();
        let mut result = Ok(None);
        for mut page in original.pages() {
            page.events += 1;
            result = decoder.push(page);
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
        let reservation = pool.reserve_model_decode(bytes).unwrap();
        assert_eq!(pool.retained_bytes(), bytes);
        let observed = reservation.retain(value).unwrap();
        let clone = observed.clone();
        drop(observed);
        assert_eq!(pool.retained_bytes(), bytes);
        drop(clone);
        assert_eq!(pool.retained_bytes(), 0);
    }
}
