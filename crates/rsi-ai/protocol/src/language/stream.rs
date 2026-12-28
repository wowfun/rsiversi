use super::{ContentDeltaKind, ContentStart, FinishReason, LanguageEvent, StreamError};
use crate::{MAX_LANGUAGE_OUTPUT_BYTES, MAX_SOURCES, MAX_WARNINGS};

/// Incremental stream grammar without retaining event payloads.
///
/// A valid stream may describe failure or incomplete output; validation is not
/// execution authority. A rejected event leaves the accepted prefix intact.
#[derive(Debug, Default)]
pub struct LanguageStreamValidator {
    blocks: Vec<Option<ContentDeltaKind>>,
    open_blocks: usize,
    assembled_bytes: usize,
    sources: usize,
    warnings: usize,
    usage_seen: bool,
    has_tool_call: bool,
    pub(super) finish_reason: Option<FinishReason>,
    failed: bool,
}

impl LanguageStreamValidator {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            blocks: Vec::new(),
            open_blocks: 0,
            assembled_bytes: 0,
            sources: 0,
            warnings: 0,
            usage_seen: false,
            has_tool_call: false,
            finish_reason: None,
            failed: false,
        }
    }

    /// Admitted UTF-8 bytes of content, Tool identifiers, sources and warnings.
    /// This excludes wire framing, provider replay and terminal error fields.
    #[must_use]
    pub const fn assembled_bytes(&self) -> usize {
        self.assembled_bytes
    }

    /// Checks one event's fields, ordering, block type, and aggregate bounds.
    #[allow(clippy::too_many_lines)] // One exhaustive transition owns the stream grammar.
    #[allow(clippy::missing_panics_doc)] // Event field validation establishes index conversion bounds.
    pub fn push(&mut self, event: &LanguageEvent) -> Result<(), StreamError> {
        self.require_open()?;
        event.validate()?;
        match event {
            LanguageEvent::ContentStarted { index, content } => {
                if usize::try_from(*index).expect("validated index fits usize") != self.blocks.len()
                {
                    return Err(StreamError::invalid(
                        "stream.non_contiguous_index",
                        format!(
                            "content index {index} is not the next contiguous index {}",
                            self.blocks.len()
                        ),
                    ));
                }
                let kind = match content {
                    ContentStart::Text => ContentDeltaKind::Text,
                    ContentStart::Reasoning => ContentDeltaKind::Reasoning,
                    ContentStart::ToolCall { id, name, .. } => {
                        self.add_bytes(id.len().saturating_add(name.len()))?;
                        self.has_tool_call = true;
                        ContentDeltaKind::ToolArguments
                    }
                };
                self.blocks.push(Some(kind));
                self.open_blocks += 1;
            }
            LanguageEvent::ContentDelta { index, delta } => {
                let (kind, text) = delta.parts();
                self.append(*index, kind, text.len())?;
            }
            LanguageEvent::ContentFinished { index } => {
                self.open_block(*index)?;
                self.blocks[usize::try_from(*index).expect("validated index fits usize")] = None;
                self.open_blocks -= 1;
            }
            LanguageEvent::Source { source } => {
                if self.sources >= MAX_SOURCES {
                    return Err(StreamError::invalid(
                        "stream.too_many_sources",
                        format!("language stream exceeds {MAX_SOURCES} sources"),
                    ));
                }
                self.add_bytes(
                    source
                        .id
                        .len()
                        .saturating_add(source.title.as_ref().map_or(0, String::len))
                        .saturating_add(source.url.as_ref().map_or(0, String::len)),
                )?;
                self.sources += 1;
            }
            LanguageEvent::Warning { warning } => {
                if self.warnings >= MAX_WARNINGS {
                    return Err(StreamError::invalid(
                        "stream.too_many_warnings",
                        format!("language stream exceeds {MAX_WARNINGS} warnings"),
                    ));
                }
                self.add_bytes(warning.code.len().saturating_add(warning.message.len()))?;
                self.warnings += 1;
            }
            LanguageEvent::Usage { .. } => {
                if self.usage_seen {
                    return Err(StreamError::invalid(
                        "stream.duplicate_usage",
                        "language stream emitted usage more than once",
                    ));
                }
                self.usage_seen = true;
            }
            LanguageEvent::Finished { reason, .. } => {
                if self.open_blocks != 0
                    && !matches!(reason, FinishReason::MaxTokens | FinishReason::Cancelled)
                {
                    return Err(StreamError::invalid(
                        "stream.content_still_open",
                        "language stream finished while a content block remained open",
                    ));
                }
                if !matches!(reason, FinishReason::MaxTokens | FinishReason::Cancelled) {
                    if self.blocks.is_empty() {
                        return Err(StreamError::invalid(
                            "stream.empty_output",
                            "successful language output must contain at least one content block",
                        ));
                    }
                    if matches!(reason, FinishReason::ToolCalls) != self.has_tool_call {
                        return Err(StreamError::invalid(
                            "stream.finish_reason_mismatch",
                            "tool-call finish reason must match the assembled content",
                        ));
                    }
                }
                self.finish_reason = Some(reason.clone());
            }
            LanguageEvent::Failed { .. } => self.failed = true,
        }
        Ok(())
    }

    /// Accepts consecutive fragments for one open block as a single transition
    /// and returns the admitted run's UTF-8 byte count.
    ///
    /// # Errors
    /// Rejects an empty run, an empty fragment, a wrong or closed block, or
    /// an output larger than the assembled byte limit. Rejection is atomic.
    pub fn push_deltas(
        &mut self,
        index: u32,
        kind: ContentDeltaKind,
        fragments: &[impl std::ops::Deref<Target = str>],
    ) -> Result<usize, StreamError> {
        self.require_open()?;
        let mut bytes = 0_usize;
        for fragment in fragments {
            if fragment.is_empty() {
                return Err(empty_delta());
            }
            bytes = bytes.saturating_add(fragment.len());
        }
        if bytes == 0 {
            return Err(empty_delta());
        }
        self.append(index, kind, bytes)?;
        Ok(bytes)
    }

    fn require_open(&self) -> Result<(), StreamError> {
        if self.finish_reason.is_some() || self.failed {
            return Err(StreamError::invalid(
                "stream.already_finished",
                "language stream emitted an event after its terminal event",
            ));
        }
        Ok(())
    }

    fn append(
        &mut self,
        index: u32,
        kind: ContentDeltaKind,
        bytes: usize,
    ) -> Result<(), StreamError> {
        if *self.open_block(index)? != kind {
            return Err(StreamError::invalid(
                "stream.content_type_mismatch",
                "content delta does not match the open block type",
            ));
        }
        self.add_bytes(bytes)
    }

    /// Checks complete-stream grammar, including failed and incomplete evidence.
    pub fn finish(&self) -> Result<(), StreamError> {
        if self.failed {
            return Ok(());
        }
        self.finish_reason.as_ref().ok_or_else(|| {
            StreamError::invalid(
                "stream.missing_finish",
                "language stream ended without a terminal event",
            )
        })?;
        Ok(())
    }

    fn open_block(&self, index: u32) -> Result<&ContentDeltaKind, StreamError> {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.blocks.get(index))
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                StreamError::invalid(
                    "stream.content_not_started",
                    format!("content index {index} is not open"),
                )
            })
    }

    fn add_bytes(&mut self, added: usize) -> Result<(), StreamError> {
        let projected = self.assembled_bytes.checked_add(added).ok_or_else(|| {
            StreamError::invalid(
                "stream.output_too_large",
                "language output byte count overflowed",
            )
        })?;
        if projected > MAX_LANGUAGE_OUTPUT_BYTES {
            return Err(StreamError::invalid(
                "stream.output_too_large",
                format!(
                    "language output exceeds the {MAX_LANGUAGE_OUTPUT_BYTES}-byte assembled limit"
                ),
            ));
        }
        self.assembled_bytes = projected;
        Ok(())
    }
}

fn empty_delta() -> StreamError {
    StreamError::invalid(
        "stream.empty_delta",
        "language content deltas must make nonempty progress",
    )
}
