use super::{
    AgentMessageContent, CancellationToken, FrozenReference, InputMessageSource,
    MAXIMUM_REFERENCE_PREVIEW_BYTES, MAXIMUM_REFERENCE_SCAN_BYTES, MAXIMUM_REFERENCE_TEXT_BYTES,
    ModelEventPurpose, ReferenceBinding, ReferenceCapture, ReferenceMetadata,
    ReferenceSnapshotEnvelope, ReferenceSnapshotRef, ReferenceSource, References, Result,
    SessionFact, SessionFactBody, SessionHeader, SessionStore, check, export, invalid,
};
use rsi_agent_session_protocol::{ReferenceContentKind, ReferenceRecord, ReferenceSelection};
use rsi_ai_protocol::{ContentDelta, LanguageEvent};
use sha2::{Digest as _, Sha256};

/// Borrowed explicit text export; no provider inputs, reasoning or raw Tool JSON.
#[derive(Debug)]
pub struct ReferenceText<'a> {
    /// Original source coordinate, never an index-generated identity.
    pub record: ReferenceRecord,
    /// Full original field. Callers must enforce their own aggregate response budget.
    pub text: std::borrow::Cow<'a, str>,
}

/// Enumerates the closed export surface of one already validated Fact.
/// Oversized text remains borrowed so the indexing owner can report an omission.
pub fn reference_texts(fact: &SessionFact) -> Vec<ReferenceText<'_>> {
    let item = |kind, content_index, text| ReferenceText {
        record: ReferenceRecord {
            sequence: fact.seq(),
            kind,
            content_index,
        },
        text: std::borrow::Cow::Borrowed(text),
    };
    match fact.body() {
        SessionFactBody::ImportedExchange {
            question, reply, ..
        } => {
            let mut fields = vec![item(ReferenceContentKind::Human, 0, question)];
            if let rsi_agent_session_protocol::ImportedReply::Answer { text, .. } = reply {
                fields.push(item(ReferenceContentKind::Assistant, 0, text));
            }
            fields
        }
        SessionFactBody::TurnAccepted { text, .. } => {
            vec![item(ReferenceContentKind::Human, 0, text)]
        }
        SessionFactBody::ImageRequested { request, .. } => {
            vec![item(ReferenceContentKind::Human, 0, request.prompt())]
        }
        SessionFactBody::InputMessageClaimed {
            source: InputMessageSource::Human { .. },
            content,
            ..
        } => content
            .iter()
            .enumerate()
            .filter_map(|(i, part)| match part {
                AgentMessageContent::Text { text } => {
                    Some(item(ReferenceContentKind::Human, i, text))
                }
                _ => None,
            })
            .collect(),
        SessionFactBody::ModelAttemptSettled {
            purpose: ModelEventPurpose::Conversation,
            attempt,
            ..
        } => {
            let mut blocks = std::collections::BTreeMap::<u32, String>::new();
            for (_, event) in attempt.events().filter_map(std::result::Result::ok) {
                if let LanguageEvent::ContentDelta {
                    index,
                    delta: ContentDelta::Text(text),
                } = event
                {
                    blocks.entry(index).or_default().push_str(&text);
                }
            }
            blocks
                .into_iter()
                .map(|(index, text)| ReferenceText {
                    record: ReferenceRecord {
                        sequence: fact.seq(),
                        kind: ReferenceContentKind::Assistant,
                        content_index: index as usize,
                    },
                    text: std::borrow::Cow::Owned(text),
                })
                .collect()
        }
        SessionFactBody::ToolResult { result, .. } => result
            .content
            .iter()
            .enumerate()
            .filter_map(|(i, part)| match part {
                rsi_tools_protocol::ToolContent::Text { text } => {
                    Some(item(ReferenceContentKind::ToolEvidence, i, text))
                }
                rsi_tools_protocol::ToolContent::Image { .. } => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Matches a single-Fact Store window to a native selection before slicing.
/// The caller verifies the full text digest and retains the read authorization.
pub fn selected_native_text<'a>(
    window: &'a rsi_agent_store_protocol::StoreFactWindow,
    selection: &ReferenceSelection,
    original_bytes: usize,
) -> Result<std::borrow::Cow<'a, str>> {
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
    let original = reference_texts(fact)
        .into_iter()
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
