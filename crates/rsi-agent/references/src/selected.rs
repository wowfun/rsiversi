use super::{
    AgentMessageContent, CancellationToken, FrozenReference, InputMessageSource,
    MAXIMUM_REFERENCE_PREVIEW_BYTES, MAXIMUM_REFERENCE_SCAN_BYTES, MAXIMUM_REFERENCE_TEXT_BYTES,
    ModelEventPurpose, ReferenceBinding, ReferenceCapture, ReferenceMetadata,
    ReferenceSnapshotEnvelope, ReferenceSnapshotRef, ReferenceSource, References, Result,
    SessionFact, SessionFactBody, SessionHeader, SessionStore, check, export, invalid,
};
use rsi_agent_session_protocol::{
    ModelStreamRecord, ReferenceContentKind, ReferenceRecord, ReferenceSelection,
};
use sha2::{Digest as _, Sha256};
use smallvec::SmallVec;
use std::borrow::Cow;

/// Borrows visible text where possible and excludes provider inputs, reasoning and raw Tool JSON.
#[derive(Debug)]
pub struct ReferenceText<'a> {
    /// Original source coordinate, never an index-generated identity.
    pub record: ReferenceRecord,
    /// Full original field. Callers must enforce their own aggregate response budget.
    pub text: Cow<'a, str>,
}

/// Enumerates the closed export surface of one already validated Fact.
/// Exports retain source indices so the indexing owner can report omissions.
pub fn reference_texts(fact: &SessionFact) -> impl DoubleEndedIterator<Item = ReferenceText<'_>> {
    fields(fact, None)
}

fn items<T>(parts: &[T], selected: Option<usize>) -> impl Iterator<Item = (usize, &T)> {
    parts
        .iter()
        .enumerate()
        .skip(selected.unwrap_or(0))
        .take(selected.map_or(parts.len(), |_| 1))
}

fn fields(
    fact: &SessionFact,
    selected: Option<usize>,
) -> impl DoubleEndedIterator<Item = ReferenceText<'_>> {
    use ReferenceContentKind::{Assistant, Human, ToolEvidence};
    let mut fields = SmallVec::<[Option<ReferenceText<'_>>; 2]>::new();
    let item = |kind, content_index, text| ReferenceText {
        record: ReferenceRecord {
            sequence: fact.seq(),
            kind,
            content_index,
        },
        text: Cow::Borrowed(text),
    };
    match fact.body() {
        SessionFactBody::ImportedExchange {
            question, reply, ..
        } => {
            fields.push(Some(item(Human, 0, question)));
            if let rsi_agent_session_protocol::ImportedReply::Answer { text, .. } = reply {
                fields.push(Some(item(Assistant, 0, text)));
            }
        }
        SessionFactBody::TurnAccepted { text, .. } => fields.push(Some(item(Human, 0, text))),
        SessionFactBody::ImageRequested { request, .. } => {
            fields.push(Some(item(Human, 0, request.prompt())));
        }
        SessionFactBody::InputMessageClaimed {
            source: InputMessageSource::Human { .. },
            content,
            ..
        } => {
            for (index, part) in items(content, selected) {
                if let AgentMessageContent::Text { text } = part {
                    fields.push(Some(item(Human, index, text)));
                }
            }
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
                let field = fields[slot].get_or_insert_with(|| {
                    item(
                        Assistant,
                        index,
                        parts.next().expect("validated nonempty text run").as_str(),
                    )
                });
                if !parts.as_slice().is_empty() {
                    let text = field.text.to_mut();
                    for part in parts {
                        text.push_str(part);
                    }
                }
            }
        }
        _ => {}
    }
    fields.into_iter().flatten()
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
    let original = fields(fact, Some(selection.record.content_index))
        .find(|text| text.record == selection.record)
        .ok_or_else(|| invalid("selected content is not exportable"))?;
    if original.text.len() != original_bytes {
        return Err(invalid("selected original full length mismatch"));
    }
    Ok(original.text)
}

fn envelope(
    source: ReferenceSource,
    target: &SessionHeader,
    selection: ReferenceSelection,
    text: &str,
) -> Result<export::ValidatedEnvelope> {
    if text.len() > MAXIMUM_REFERENCE_TEXT_BYTES
        || hex::encode(Sha256::digest(text.as_bytes())) != selection.text_sha256
    {
        return Err(invalid("selected original text mismatch or limit"));
    }
    let text = text
        .get(selection.start..selection.end)
        .ok_or_else(|| invalid("selection must be within the original at UTF-8 boundaries"))?
        .to_owned();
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

async fn publish(
    store: &dyn SessionStore,
    envelope: export::ValidatedEnvelope,
    stop: &CancellationToken,
    capture_id: String,
) -> Result<(FrozenReference, rsi_agent_store_protocol::PreparedCasObject)> {
    check(stop)?;
    let bytes = serde_json::to_vec(&envelope).map_err(invalid)?.into();
    let object = store.put_cas(bytes).await?;
    check(stop)?;
    let reference = envelope.into_frozen(ReferenceSnapshotRef {
        capture_id,
        sha256: object.sha256.clone(),
        byte_len: object.byte_len,
    })?;
    Ok((reference, object))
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

impl References {
    /// Rereads one precise native original, even outside the current suffix.
    pub async fn capture_selected(
        &self,
        original_bytes: usize,
        context: super::CaptureContext,
        selection: ReferenceSelection,
        cancellation: CancellationToken,
    ) -> Result<FrozenReference> {
        context.check()?;
        selection.validate().map_err(invalid)?;
        let pending = self.pending.clone();
        let reservation = pending.reserve(context.target().session_id())?;
        let (reference, object, reservation) = self
            .run(cancellation, move |store, stop, _| async move {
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
                    return Err(invalid("selected source Header or workspace mismatch"));
                }
                let _validation = store.prepare_session(&source.session_id).await?;
                check(&stop)?;
                context.check()?;
                let window = store
                    .read_fact_window(
                        &source.session_id,
                        selection.record.sequence - 1,
                        1,
                        MAXIMUM_REFERENCE_SCAN_BYTES,
                    )
                    .await?;
                check(&stop)?;
                let text = selected_native_text(&window, &selection, original_bytes)?;
                let envelope =
                    envelope(context.source().clone(), context.target(), selection, &text)?;
                context.check()?;
                let (reference, object) =
                    publish(&*store, envelope, &stop, reservation.id.clone()).await?;
                context.check()?;
                Ok((reference, object, reservation))
            })
            .await?;
        pending.publish(
            reference.metadata.target.session_id.clone(),
            object,
            reservation,
        )?;
        Ok(reference)
    }

    /// Freezes a trusted observed original without reinterpreting it as native Facts.
    pub async fn capture_observed(
        &self,
        original: ObservedReferenceText,
        context: super::CaptureContext,
        cancellation: CancellationToken,
    ) -> Result<FrozenReference> {
        context.check()?;
        if original.source.native().is_some()
            || &original.coordinates != context.coordinates()
            || &original.source != context.source()
        {
            return Err(invalid("observed source kind or workspace mismatch"));
        }
        original.selection.validate().map_err(invalid)?;
        let envelope = envelope(
            original.source,
            context.target(),
            original.selection,
            &original.text,
        )?;
        let pending = self.pending.clone();
        let reservation = pending.reserve(context.target().session_id())?;
        let (reference, object, reservation) = self
            .run(cancellation, move |store, stop, _| async move {
                context.check()?;
                let (reference, object) =
                    publish(&*store, envelope, &stop, reservation.id.clone()).await?;
                context.check()?;
                Ok((reference, object, reservation))
            })
            .await?;
        pending.publish(
            reference.metadata.target.session_id.clone(),
            object,
            reservation,
        )?;
        Ok(reference)
    }
}
