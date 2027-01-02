use super::{
    AgentMessageContent, CancellationToken, CaptureContext, FrozenReference, InputMessageSource,
    MAXIMUM_REFERENCE_PREVIEW_BYTES, MAXIMUM_REFERENCE_SCAN_BYTES, MAXIMUM_REFERENCE_SCAN_FACTS,
    MAXIMUM_REFERENCE_TEXT_BYTES, ModelEventPurpose, ReferenceBinding, ReferenceCapture,
    ReferenceMetadata, ReferenceSnapshotEnvelope, ReferenceSnapshotRef, ReferenceSource,
    References, Result, SessionFact, SessionFactBody, SessionHeader, SessionStore, check, export,
    invalid,
};
use rsi_agent_session_protocol::{
    ModelStreamRecord, ReferenceContentKind, ReferenceRecord, ReferenceSelection,
};
use sha2::{Digest as _, Sha256};
use smallvec::SmallVec;
use std::borrow::Cow;

type Field<'a> = (ReferenceRecord, Cow<'a, str>);
type Fields<'a> = SmallVec<[Option<Field<'a>>; 2]>;

/// Visible original text in source order. Gaps retain their original content indices.
#[derive(Debug)]
pub struct ReferenceTexts<'a>(smallvec::IntoIter<[Option<Field<'a>>; 2]>);

impl<'a> Iterator for ReferenceTexts<'a> {
    type Item = Field<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.find_map(std::convert::identity)
    }
}

fn items<T>(
    parts: impl IntoIterator<Item = T>,
    selected: Option<usize>,
) -> impl Iterator<Item = (usize, T)> {
    parts
        .into_iter()
        .enumerate()
        .skip(selected.unwrap_or(0))
        .take(selected.map_or(usize::MAX, |_| 1))
}

fn field(
    sequence: u64,
    kind: ReferenceContentKind,
    content_index: usize,
    text: Cow<'_, str>,
) -> Field<'_> {
    (
        ReferenceRecord {
            sequence,
            kind,
            content_index,
        },
        text,
    )
}

// The same patterns bind &String for reads and &mut String for a consumed Fact.
// Keep source filtering and content coordinates identical in both cases.
macro_rules! messages {
    ($seq:expr, $body:expr, $selected:expr, $text:expr, $other:ident) => {{
        use ReferenceContentKind::{Assistant, Human};
        let mut fields = Fields::new();
        let mut emit = |kind, index, text| {
            fields.push(Some(field($seq, kind, index, $text(text))));
        };
        match $body {
            SessionFactBody::ImportedExchange {
                question, reply, ..
            } => {
                emit(Human, 0, question);
                if let rsi_agent_session_protocol::ImportedReply::Answer { text, .. } = reply {
                    emit(Assistant, 0, text);
                }
            }
            SessionFactBody::TurnAccepted { text, .. } => emit(Human, 0, text),
            SessionFactBody::InputMessageClaimed {
                source: InputMessageSource::Human { .. },
                content,
                ..
            } => {
                for (index, part) in items(content, $selected) {
                    if let AgentMessageContent::Text { text } = part {
                        emit(Human, index, text);
                    }
                }
            }
            other => fields = $other($seq, other, $selected),
        }
        fields
    }};
}

/// Consume the validated Fact. Transfer decoded strings into the index and leave
/// shared data borrowed so skipped fields never have to be copied.
pub fn with_reference_texts<R>(
    fact: SessionFact,
    consume: impl FnOnce(ReferenceTexts<'_>) -> R,
) -> R {
    let sequence = fact.seq();
    let mut body = fact.into_body();
    let take = |s| Cow::Owned(std::mem::take(s));
    let fields = messages!(sequence, &mut body, None, take, take_shared);
    consume(ReferenceTexts(fields.into_iter()))
}

pub(super) fn reference_texts(
    fact: &SessionFact,
    selected: Option<usize>,
) -> impl DoubleEndedIterator<Item = Field<'_>> {
    let fields = messages!(fact.seq(), fact.body(), selected, Cow::from, shared);
    fields.into_iter().flatten()
}

fn take_shared(sequence: u64, body: &mut SessionFactBody, selected: Option<usize>) -> Fields<'_> {
    if let SessionFactBody::ToolResult { result, .. } = body
        && let Some(result) = std::sync::Arc::get_mut(result)
    {
        let mut fields = Fields::new();
        for (index, part) in result.take_content().into_iter().enumerate() {
            if let rsi_tools_protocol::ToolContent::Text { text } = part {
                fields.push(Some(field(
                    sequence,
                    ReferenceContentKind::ToolEvidence,
                    index,
                    Cow::Owned(text),
                )));
            }
        }
        return fields;
    }
    shared(sequence, body, selected)
}

fn shared(sequence: u64, body: &SessionFactBody, selected: Option<usize>) -> Fields<'_> {
    use ReferenceContentKind::{Assistant, Human, ToolEvidence};
    let mut fields = Fields::new();
    let item = |kind, index, text| field(sequence, kind, index, Cow::Borrowed(text));
    match body {
        SessionFactBody::ImageRequested { request, .. } => {
            fields.push(Some(item(Human, 0, request.prompt())));
        }
        SessionFactBody::ToolResult { result, .. } => {
            for (index, part) in items(&result.content, selected) {
                if let rsi_tools_protocol::ToolContent::Text { text } = part {
                    fields.push(Some(item(ToolEvidence, index, text)));
                }
            }
        }
        SessionFactBody::ModelAttemptSettled {
            purpose: ModelEventPurpose::Conversation,
            attempt,
            ..
        } => {
            // Starts have bounded, contiguous indices. Text can arrive out of order.
            for record in attempt.records() {
                let ModelStreamRecord::Text { i, s, .. } = record else {
                    continue;
                };
                let index = *i as usize;
                let slot = match selected {
                    Some(only) if only != index => continue,
                    Some(_) => 0,
                    None => index,
                };
                if slot >= fields.len() {
                    fields.resize_with(slot + 1, || None);
                }
                let mut parts = s.iter();
                let (_, text) = fields[slot].get_or_insert_with(|| {
                    item(
                        Assistant,
                        index,
                        parts.next().expect("validated nonempty text run").as_str(),
                    )
                });
                if !parts.as_slice().is_empty() {
                    let text = text.to_mut();
                    for part in parts {
                        text.push_str(part);
                    }
                }
            }
        }
        _ => {}
    }
    fields
}

/// Matches a single-Fact Store window to a native selection before slicing.
/// The caller verifies the full text digest and retains the read authorization.
pub fn selected_native_text<'a>(
    window: &'a rsi_agent_store_protocol::StoreFactWindow,
    selection: &ReferenceSelection,
    original_bytes: usize,
) -> Result<Cow<'a, str>> {
    if window.durable_seq < selection.through_seq
        || !window.omitted.is_empty()
        || window.encoded_bytes != selection.scanned_bytes
    {
        return Err(invalid(
            "selected original cutoff or encoded length mismatch",
        ));
    }
    let fact = window
        .facts
        .first()
        .ok_or_else(|| invalid("selected original is unavailable"))?;
    let (_, text) = reference_texts(fact, Some(selection.record.content_index))
        .find(|(record, _)| *record == selection.record)
        .ok_or_else(|| invalid("selected content is not exportable"))?;
    if text.len() != original_bytes {
        return Err(invalid("selected original full length mismatch"));
    }
    Ok(text)
}

fn envelope(
    source: ReferenceSource,
    target: &SessionHeader,
    selection: ReferenceSelection,
    text: Cow<'_, str>,
) -> Result<export::ValidatedEnvelope> {
    if text.len() > MAXIMUM_REFERENCE_TEXT_BYTES
        || hex::encode(Sha256::digest(text.as_bytes())) != selection.text_sha256
    {
        return Err(invalid("selected original text mismatch or limit"));
    }
    let text = if selection.start == 0 && selection.end == text.len() {
        text.into_owned()
    } else {
        text.get(selection.start..selection.end)
            .ok_or_else(|| invalid("selection must be within the original at UTF-8 boundaries"))?
            .to_owned()
    };
    export::ValidatedEnvelope::new(ReferenceSnapshotEnvelope {
        version: ReferenceSnapshotEnvelope::VERSION,
        metadata: ReferenceMetadata {
            source,
            target: ReferenceBinding {
                session_id: target.session_id().clone(),
                header_sha256: target.fingerprint().to_owned(),
            },
            capture: ReferenceCapture::Selected { selection },
            text_bytes: text.len(),
        },
        preview: text[..text.floor_char_boundary(text.len().min(MAXIMUM_REFERENCE_PREVIEW_BYTES))]
            .into(),
        text,
    })
}

/// Original observed text reread by its product owner after authorization.
/// This trusted in-process value is never deserialized from a search hit or API input.
/// The caller owns workspace authorization, epoch/record lookup and pre-body limits.
#[derive(Debug)]
pub struct ObservedReferenceText {
    /// Observed provenance (native is rejected).
    pub source: ReferenceSource,
    /// Canonical workspace established by the source owner.
    pub coordinates: rsi_agent_session_protocol::ExecutionCoordinates,
    /// Exact original field obtained from the journal.
    pub text: String,
    /// Validated original coordinate, cutoff and encoded bytes.
    pub selection: ReferenceSelection,
}

enum Original {
    Native(Option<(ReferenceSelection, usize)>),
    Observed(ObservedReferenceText),
}

impl References {
    /// Captures a durable source's current bounded suffix for this actual target.
    pub async fn capture(
        &self,
        context: CaptureContext,
        cancellation: CancellationToken,
    ) -> Result<FrozenReference> {
        self.freeze(context, Original::Native(None), cancellation)
            .await
    }

    /// Rereads one precise native original, even outside the current suffix.
    pub async fn capture_selected(
        &self,
        original_bytes: usize,
        context: CaptureContext,
        selection: ReferenceSelection,
        cancellation: CancellationToken,
    ) -> Result<FrozenReference> {
        selection.validate().map_err(invalid)?;
        self.freeze(
            context,
            Original::Native(Some((selection, original_bytes))),
            cancellation,
        )
        .await
    }

    /// Freezes a trusted observed original without reinterpreting it as native Facts.
    pub async fn capture_observed(
        &self,
        original: ObservedReferenceText,
        context: CaptureContext,
        cancellation: CancellationToken,
    ) -> Result<FrozenReference> {
        if original.source.native().is_some()
            || &original.coordinates != context.coordinates()
            || &original.source != context.source()
        {
            return Err(invalid("observed source kind or workspace mismatch"));
        }
        original.selection.validate().map_err(invalid)?;
        self.freeze(context, Original::Observed(original), cancellation)
            .await
    }

    async fn freeze(
        &self,
        context: CaptureContext,
        original: Original,
        cancellation: CancellationToken,
    ) -> Result<FrozenReference> {
        context.check()?;
        let reservation = self.pending.reserve(context.target().session_id())?;
        let (reference, object, reservation, context) = self
            .run(cancellation, move |store, stop| async move {
                let _validation;
                let envelope = match original {
                    Original::Native(selection) => {
                        let source = context
                            .source()
                            .native()
                            .ok_or_else(|| invalid("expected a native capture source"))?;
                        let header = store.header(&source.session_id).await?;
                        check(&stop)?;
                        context.check()?;
                        if header.fingerprint() != source.header_sha256
                            || header.coordinates() != context.coordinates()
                            || header.protection().is_some()
                        {
                            return Err(invalid("source Header or workspace mismatch"));
                        }
                        _validation = store.prepare_session(&source.session_id).await?;
                        check(&stop)?;
                        context.check()?;
                        native_envelope(&*store, &context, &header, selection, &stop).await?
                    }
                    Original::Observed(observed) => envelope(
                        observed.source,
                        context.target(),
                        observed.selection,
                        Cow::Owned(observed.text),
                    )?,
                };
                let bytes = serde_json::to_vec(&envelope).map_err(invalid)?.into();
                check(&stop)?;
                context.check()?;
                let object = store.put_cas(bytes).await?;
                let reference = envelope.into_frozen(ReferenceSnapshotRef {
                    capture_id: reservation.id.clone(),
                    sha256: object.sha256.clone(),
                    byte_len: object.byte_len,
                })?;
                Ok((reference, object, reservation, context))
            })
            .await?;
        context.check()?;
        self.pending
            .publish(context.target().session_id(), object, reservation)?;
        Ok(reference)
    }
}

async fn native_envelope(
    store: &dyn SessionStore,
    context: &CaptureContext,
    header: &SessionHeader,
    selection: Option<(ReferenceSelection, usize)>,
    stop: &CancellationToken,
) -> Result<export::ValidatedEnvelope> {
    if let Some((selection, original_bytes)) = selection {
        let window = store
            .read_fact_window(
                header.session_id(),
                selection.record.sequence - 1,
                1,
                MAXIMUM_REFERENCE_SCAN_BYTES,
            )
            .await?;
        check(stop)?;
        context.check()?;
        let text = selected_native_text(&window, &selection, original_bytes)?;
        envelope(context.source().clone(), context.target(), selection, text)
    } else {
        let suffix = store
            .read_fact_suffix(
                header.session_id(),
                MAXIMUM_REFERENCE_SCAN_FACTS,
                MAXIMUM_REFERENCE_SCAN_BYTES,
            )
            .await?;
        check(stop)?;
        context.check()?;
        export::capture(header, context.target(), suffix)
    }
}
