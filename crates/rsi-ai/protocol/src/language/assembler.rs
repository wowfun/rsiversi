use serde::Serialize;

use super::{
    AiError, ContentBlock, ContentDeltaKind, ContentStart, FinishReason, LanguageAssemblyError,
    LanguageEvent, LanguageOutput, LanguagePartialOutput, LanguageStreamValidator,
    ProviderExtension, Source, StreamError, TokenUsage, ToolCall, Warning,
};

/// Collects output after applying the shared stream grammar.
/// Serialization exposes diagnostic state, not a resumable checkpoint. Restore
/// reconstructs an assembler only by applying validated events.
#[derive(Debug, Default, Serialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct LanguageAssembler {
    #[serde(skip)]
    grammar: LanguageStreamValidator,
    content: Vec<ContentBlock>,
    usage: Option<TokenUsage>,
    replay: Option<ProviderExtension>,
    failure: Option<AiError>,
    warnings: Vec<Warning>,
    sources: Vec<Source>,
}

impl LanguageAssembler {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            grammar: LanguageStreamValidator::new(),
            content: Vec::new(),
            usage: None,
            replay: None,
            failure: None,
            warnings: Vec::new(),
            sources: Vec::new(),
        }
    }

    /// Checks grammar and bounds before retaining one normalized event.
    pub fn push(&mut self, event: &LanguageEvent) -> Result<(), StreamError> {
        self.grammar.push(event)?;
        match event {
            LanguageEvent::ContentStarted { content, .. } => {
                let block = match content {
                    ContentStart::Text => ContentBlock::Text {
                        text: String::new(),
                    },
                    ContentStart::Reasoning => ContentBlock::Reasoning {
                        text: String::new(),
                    },
                    ContentStart::ToolCall { id, name, kind } => ContentBlock::ToolCall(ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        arguments: String::new(),
                        kind: *kind,
                    }),
                };
                self.content.push(block);
            }
            LanguageEvent::ContentDelta { index, delta } => {
                self.content_buffer(*index).push_str(delta.parts().1);
            }
            LanguageEvent::ContentFinished { .. } => {}
            LanguageEvent::Source { source } => self.sources.push(source.clone()),
            LanguageEvent::Warning { warning } => self.warnings.push(warning.clone()),
            LanguageEvent::Usage { usage } => self.usage = Some(*usage),
            LanguageEvent::Finished { replay, .. } => self.replay.clone_from(replay),
            LanguageEvent::Failed { error, replay } => {
                self.failure = Some(error.clone());
                self.replay.clone_from(replay);
            }
        }
        Ok(())
    }

    /// Appends a packed run without constructing an owned event per fragment.
    ///
    /// # Errors
    /// Propagates the same atomic rejection as [`LanguageStreamValidator::push_deltas`].
    pub fn push_deltas(
        &mut self,
        index: u32,
        kind: ContentDeltaKind,
        fragments: &[impl std::ops::Deref<Target = str>],
    ) -> Result<(), StreamError> {
        let bytes = self.grammar.push_deltas(index, kind, fragments)?;
        let buffer = self.content_buffer(index);
        buffer.reserve(bytes);
        for fragment in fragments {
            buffer.push_str(fragment);
        }
        Ok(())
    }

    fn content_buffer(&mut self, index: u32) -> &mut String {
        // Both entry points have already validated the index and block kind.
        match &mut self.content[usize::try_from(index).expect("accepted block index")] {
            ContentBlock::Text { text } | ContentBlock::Reasoning { text } => text,
            ContentBlock::ToolCall(call) => &mut call.arguments,
        }
    }

    /// Returns complete output or bounded partial evidence after a terminal event.
    #[allow(clippy::missing_panics_doc)] // The validated non-failed terminal carries its reason.
    pub fn finish(self) -> Result<LanguageOutput, LanguageAssemblyError> {
        self.grammar.finish()?;
        if let Some(error) = self.failure {
            return Err(LanguageAssemblyError::Provider {
                error,
                partial: Box::new(LanguagePartialOutput {
                    content: self.content,
                    usage: self.usage,
                    replay: self.replay,
                    warnings: self.warnings,
                    sources: self.sources,
                }),
            });
        }
        let finish_reason = self
            .grammar
            .finish_reason
            .expect("validated non-failed terminal has a finish reason");
        if finish_reason == FinishReason::MaxTokens {
            return Err(LanguageAssemblyError::Incomplete {
                partial: Box::new(LanguagePartialOutput {
                    content: self.content,
                    usage: self.usage,
                    replay: self.replay,
                    warnings: self.warnings,
                    sources: self.sources,
                }),
            });
        }
        Ok(LanguageOutput {
            content: self.content,
            finish_reason,
            usage: self.usage,
            replay: self.replay,
            warnings: self.warnings,
            sources: self.sources,
        })
    }
}
