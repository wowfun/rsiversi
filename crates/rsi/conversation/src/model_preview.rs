//! Bounded semantic model blocks shared by durable and live renderers.
use crate::{FactField, FieldWindow};
use rsi_agent_session_protocol::{EffectId, ModelAttemptLog, ModelStreamRecord, TurnId};
use rsi_ai_protocol::{ContentDelta, ContentStart, LanguageEvent};
use std::collections::BTreeMap;

/// One original model content block with a bounded leading display window.
#[derive(Clone, Debug)]
pub struct ModelBlockPreview {
    /// Original provider-neutral content index.
    pub index: u16,
    /// Stable source field within the single settlement Fact.
    pub field: FactField,
    /// Bounded safe UTF-8 source window.
    pub window: FieldWindow,
    /// Original first-block offset in milliseconds.
    pub started_ms: u64,
    /// Last known closing offset, including interrupted terminal closure.
    pub ended_ms: Option<u64>,
}
/// Finite retained preview independent of fragment count.
#[derive(Clone, Debug)]
pub struct ModelPreviewState {
    blocks: BTreeMap<u16, ModelBlockPreview>,
    maximum_block: usize,
    remaining: usize,
}
impl ModelPreviewState {
    /// Limits each block and the aggregate retained text independently.
    pub fn new(maximum_block: usize, maximum_total: usize) -> Self {
        Self {
            blocks: BTreeMap::new(),
            maximum_block: maximum_block.min(crate::MAXIMUM_WINDOW_BYTES),
            remaining: maximum_total,
        }
    }
    /// Reduces one validated normalized event without retaining original fragments.
    pub fn push(&mut self, elapsed: u64, event: &LanguageEvent) {
        match event {
            LanguageEvent::ContentStarted { index, content } => {
                let Ok(index) = u16::try_from(*index) else {
                    return;
                };
                let field = match content {
                    ContentStart::Text => FactField::ModelText { index },
                    ContentStart::Reasoning => FactField::ModelReasoning { index },
                    ContentStart::ToolCall { .. } => return,
                };
                self.blocks
                    .entry(index)
                    .or_insert_with(|| ModelBlockPreview {
                        index,
                        field,
                        window: FieldWindow {
                            text: String::new(),
                            start: 0,
                            end: 0,
                            more: false,
                        },
                        started_ms: elapsed,
                        ended_ms: None,
                    });
            }
            LanguageEvent::ContentDelta {
                index,
                delta: ContentDelta::Text(text) | ContentDelta::Reasoning(text),
            } => self.append(*index, [text.as_str()]),
            LanguageEvent::ContentFinished { index } => {
                if let Ok(index) = u16::try_from(*index)
                    && let Some(block) = self.blocks.get_mut(&index)
                {
                    block.ended_ms = Some(elapsed);
                }
            }
            LanguageEvent::Finished { .. } | LanguageEvent::Failed { .. } => {
                for block in self.blocks.values_mut() {
                    block.ended_ms.get_or_insert(elapsed);
                }
            }
            _ => {}
        }
    }
    /// Ordered content blocks, with no whole-attempt text duplication.
    pub fn blocks(&self) -> impl Iterator<Item = &ModelBlockPreview> {
        self.blocks.values()
    }
    fn append<'a>(&mut self, index: u32, parts: impl IntoIterator<Item = &'a str>) {
        let Ok(index) = u16::try_from(index) else {
            return;
        };
        let Some(block) = self.blocks.get_mut(&index) else {
            return;
        };
        let window = &mut block.window;
        if window.more {
            return;
        }
        for text in parts {
            let left = self.remaining.min(self.maximum_block - window.end);
            let take = text.floor_char_boundary(left.min(text.len()));
            window.text.push_str(&text[..take]);
            window.end += take;
            self.remaining -= take;
            if take < text.len() {
                window.more = true;
                break;
            }
        }
    }
}
/// Projects one durable compact attempt with the same reducer as live output.
pub fn model_previews(
    attempt: &ModelAttemptLog,
    maximum_block: usize,
    maximum_total: usize,
) -> ModelPreviewState {
    let mut state = ModelPreviewState::new(maximum_block, maximum_total);
    for record in attempt.records() {
        match record {
            ModelStreamRecord::Event { t, e } => state.push(*t, e),
            ModelStreamRecord::Text { i, s, .. } | ModelStreamRecord::Reasoning { i, s, .. } => {
                state.append(*i, s.iter().map(AsRef::as_ref));
            }
            ModelStreamRecord::ToolArgs { .. } => {}
        }
    }
    state
}

/// One admitted projection and one bounded candidate awaiting its durable start.
/// The original prefixes are never retained.
#[derive(Clone, Debug, Default)]
pub struct LiveModelPreview {
    current: Option<LivePreview>,
    pending: Option<LivePreview>,
    expected: Option<(TurnId, EffectId)>,
    fact_seq: u64,
}
#[derive(Clone, Debug)]
struct LivePreview {
    turn: TurnId,
    effect: EffectId,
    purpose: rsi_agent_session_protocol::ModelEventPurpose,
    revision: u64,
    cursor: rsi_agent_session_protocol::ModelEventCursor,
    state: ModelPreviewState,
}
impl LivePreview {
    fn matches(&self, turn: &TurnId, effect: &EffectId) -> bool {
        self.turn == *turn && self.effect == *effect
    }
}
impl LiveModelPreview {
    /// Admits only the newest durable started attempt; history backfills are inert.
    /// Returns whether an already received candidate became visible.
    pub fn started(&mut self, seq: u64, turn: &TurnId, effect: &EffectId) -> bool {
        if seq > self.fact_seq {
            self.fact_seq = seq;
            self.expected = Some((turn.clone(), effect.clone()));
            if self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.matches(turn, effect))
            {
                self.current = self.pending.take();
                return true;
            }
        }
        false
    }
    /// Incrementally applies unseen original events, including after slow-reader resynchronization.
    ///
    /// # Errors
    /// Returns a decoding error if the retained event cursor cannot read the snapshot.
    pub fn update(
        &mut self,
        snapshot: &rsi_agent_turn_protocol::ModelLiveSnapshot,
        maximum_block: usize,
        maximum_total: usize,
    ) -> rsi_agent_session_protocol::Result<bool> {
        use rsi_agent_turn_protocol::ModelLiveStatus;
        let turn = &snapshot.turn_id;
        let effect = &snapshot.effect_id;
        let admitted = self
            .expected
            .as_ref()
            .is_some_and(|(t, e)| t == turn && e == effect);
        let slot = if admitted {
            &mut self.current
        } else {
            &mut self.pending
        };
        if matches!(snapshot.status, ModelLiveStatus::Abandoned) {
            let removed = slot
                .as_ref()
                .is_some_and(|value| value.matches(turn, effect));
            if removed {
                *slot = None;
            }
            return Ok(admitted && removed);
        }
        if matches!(snapshot.status, ModelLiveStatus::Committed { .. }) {
            if self
                .pending
                .as_ref()
                .is_some_and(|value| value.matches(turn, effect))
            {
                self.pending = None;
            }
            return Ok(false);
        }
        if slot
            .as_ref()
            .is_none_or(|current| !current.matches(turn, effect))
        {
            *slot = Some(LivePreview {
                turn: snapshot.turn_id.clone(),
                effect: snapshot.effect_id.clone(),
                purpose: snapshot.purpose,
                revision: 0,
                cursor: rsi_agent_session_protocol::ModelEventCursor::default(),
                state: ModelPreviewState::new(maximum_block, maximum_total),
            });
        }
        let Some(current) = slot.as_mut() else {
            return Ok(false);
        };
        if snapshot.revision <= current.revision {
            return Ok(false);
        }
        for event in snapshot.prefix.events_after(&mut current.cursor) {
            let (elapsed, event) = event?;
            current.state.push(elapsed, &event);
        }
        current.revision = snapshot.revision;
        Ok(admitted)
    }
    /// Removes only the matching transient projection once its durable Fact is available.
    pub fn settle(&mut self, seq: u64, turn: &TurnId, effect: &EffectId) {
        if seq > self.fact_seq {
            self.fact_seq = seq;
            self.expected = None;
        }
        if self
            .current
            .as_ref()
            .is_some_and(|current| current.matches(turn, effect))
        {
            self.current = None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.matches(turn, effect))
        {
            self.pending = None;
        }
    }
    /// Current transient content, with no durable provenance.
    pub fn view(
        &self,
    ) -> Option<(
        &TurnId,
        &EffectId,
        rsi_agent_session_protocol::ModelEventPurpose,
        &ModelPreviewState,
    )> {
        self.current.as_ref().map(|current| {
            (
                &current.turn,
                &current.effect,
                current.purpose,
                &current.state,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{
        EffectId, ModelAttemptBuilder, ModelEventPurpose, SessionId, TurnId,
    };
    use rsi_agent_turn_protocol::{ModelLiveSnapshot, ModelLiveStatus};

    fn snapshot(effect: &str, text: &str) -> ModelLiveSnapshot {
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
            .push(
                1,
                LanguageEvent::ContentDelta {
                    index: 0,
                    delta: ContentDelta::Text(text.into()),
                },
            )
            .unwrap();
        ModelLiveSnapshot {
            after_seq: 0,
            session_id: SessionId::new("session").unwrap(),
            turn_id: TurnId::new("turn").unwrap(),
            effect_id: EffectId::new(effect).unwrap(),
            purpose: ModelEventPurpose::Conversation,
            revision: 1,
            prefix: builder.prefix(),
            status: ModelLiveStatus::Streaming,
        }
    }

    #[test]
    fn packed_runs_preserve_live_block_windows_and_separate_inherited_fields() {
        use rsi_ai_protocol::FinishReason;
        let mut builder = ModelAttemptBuilder::new();
        let mut time = 0;
        for (index, content, parts) in [
            (0, ContentStart::Reasoning, ["first", "界", "thought"]),
            (1, ContentStart::Text, ["a", "🤝", "bc"]),
            (2, ContentStart::Text, ["界", "x", "done"]),
        ] {
            let thought = matches!(content, ContentStart::Reasoning);
            builder
                .push(time, LanguageEvent::ContentStarted { index, content })
                .unwrap();
            for part in parts {
                time += 1;
                let delta = if thought {
                    ContentDelta::Reasoning(part.into())
                } else {
                    ContentDelta::Text(part.into())
                };
                builder
                    .push(time, LanguageEvent::ContentDelta { index, delta })
                    .unwrap();
            }
            time += 1;
            builder
                .push(time, LanguageEvent::ContentFinished { index })
                .unwrap();
        }
        builder
            .push(
                time,
                LanguageEvent::Finished {
                    reason: FinishReason::Stop,
                    replay: None,
                },
            )
            .unwrap();
        let attempt = builder.finish(true).unwrap();
        for cap in [0, 1, 4, 5, 7, 8, 10, 15, 16, 32] {
            let mut live = ModelPreviewState::new(cap, 16);
            for item in attempt.events() {
                let (elapsed, event) = item.unwrap();
                live.push(elapsed, &event);
            }
            let packed = model_previews(&attempt, cap, 16);
            assert_eq!(packed.blocks().count(), 3);
            for (before, after) in live.blocks().zip(packed.blocks()) {
                assert_eq!(before.index, after.index);
                assert_eq!(before.field, after.field);
                assert_eq!(before.window, after.window);
                assert_eq!(before.started_ms, after.started_ms);
                assert_eq!(before.ended_ms, after.ended_ms);
            }
            let (answer, reasoning, truncated) = attempt.visible_text_prefixes(cap, true);
            let (full, thoughts) = attempt.extract_visible_text_and_reasoning();
            assert_eq!(
                answer,
                &full[..full.floor_char_boundary(cap.min(full.len()))]
            );
            assert_eq!(
                reasoning,
                &thoughts[..thoughts.floor_char_boundary(cap.min(thoughts.len()))]
            );
            assert_eq!(truncated, full.len() > cap || thoughts.len() > cap);
        }
    }

    #[test]
    fn same_effect_in_another_turn_cannot_take_or_remove_a_preview() {
        let a = snapshot("shared", "first");
        let mut b = snapshot("shared", "second");
        b.turn_id = TurnId::new("other").unwrap();
        let mut live = LiveModelPreview::default();
        live.started(1, &a.turn_id, &a.effect_id);
        assert!(live.update(&a, 32, 32).unwrap());
        assert!(!live.update(&b, 32, 32).unwrap());
        assert_eq!(live.view().unwrap().0, &a.turn_id);
        live.settle(2, &a.turn_id, &a.effect_id);
        assert!(live.started(3, &b.turn_id, &b.effect_id));
        live.settle(2, &a.turn_id, &a.effect_id);
        assert_eq!(
            live.view().unwrap().3.blocks().next().unwrap().window.text,
            "second"
        );
    }

    #[test]
    fn prefix_before_started_is_visible_without_another_model_delta() {
        let a = snapshot("a", "Waiting for native fixture release.");
        let mut live = LiveModelPreview::default();
        assert!(!live.update(&a, 1024, 2048).unwrap());
        assert!(live.view().is_none());
        live.started(2, &a.turn_id, &a.effect_id);
        assert_eq!(
            live.view().unwrap().3.blocks().next().unwrap().window.text,
            "Waiting for native fixture release."
        );
    }

    #[test]
    fn pending_preview_is_bounded_replaced_and_retired_before_admission() {
        let a = snapshot("a", "obsolete");
        let mut b = snapshot("b", &"界🦀".repeat(200));
        let mut live = LiveModelPreview::default();
        live.update(&a, 10, 10).unwrap();
        live.update(&b, 10, 10).unwrap();
        assert!(!live.started(1, &a.turn_id, &a.effect_id));
        assert!(live.view().is_none());
        assert!(live.started(2, &b.turn_id, &b.effect_id));
        assert_eq!(
            live.view().unwrap().3.blocks().next().unwrap().window.text,
            "界🦀界"
        );
        live.settle(3, &b.turn_id, &b.effect_id);
        for status in [
            ModelLiveStatus::Abandoned,
            ModelLiveStatus::Committed { fact_seq: 6 },
        ] {
            let mut candidate = LiveModelPreview::default();
            b.status = ModelLiveStatus::Streaming;
            candidate.update(&b, 10, 10).unwrap();
            b.status = status;
            candidate.update(&b, 10, 10).unwrap();
            assert!(!candidate.started(2, &b.turn_id, &b.effect_id));
            assert!(candidate.view().is_none());
        }
    }

    #[test]
    fn durable_admission_prevents_cross_plane_duplicates_and_history_rewinds() {
        let a = snapshot("a", "界🦀");
        let b = snapshot("b", "second");
        let mut live = LiveModelPreview::default();
        assert!(!live.update(&a, 1024, 2048).unwrap());
        assert!(live.started(2, &a.turn_id, &a.effect_id));
        assert!(!live.update(&a, 1024, 2048).unwrap());
        live.settle(3, &a.turn_id, &a.effect_id);
        live.started(5, &b.turn_id, &b.effect_id);
        assert!(live.update(&b, 1024, 2048).unwrap());
        live.started(2, &a.turn_id, &a.effect_id);
        live.settle(3, &a.turn_id, &a.effect_id);
        assert!(!live.update(&a, 1024, 2048).unwrap());
        assert_eq!(
            live.view().unwrap().3.blocks().next().unwrap().window.text,
            "second"
        );
        live.settle(6, &b.turn_id, &b.effect_id);
        assert!(!live.update(&b, 1024, 2048).unwrap());
        assert!(live.view().is_none());
    }

    #[test]
    fn slow_reader_resync_bounds_unicode_and_abandonment_clears_transient_output() {
        let mut value = snapshot("a", &"界🦀".repeat(200));
        let mut live = LiveModelPreview::default();
        live.started(2, &value.turn_id, &value.effect_id);
        assert!(live.update(&value, 10, 10).unwrap());
        let block = live.view().unwrap().3.blocks().next().unwrap();
        assert_eq!(block.window.text, "界🦀界");
        assert!(block.window.more);
        value.status = ModelLiveStatus::Abandoned;
        assert!(live.update(&value, 10, 10).unwrap());
        assert!(live.view().is_none());
    }
}
