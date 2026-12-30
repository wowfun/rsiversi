use super::*;
use rsi_agent_session_protocol::{EvidencePart, EvidenceSection};
use rsi_agent_store_protocol::EvidenceDigests;

type Reference<'a> = (u64, EvidenceSection, &'a str, u32);

/// Cache misses use one bounded Store read per distinct original sequence.
/// Fact construction owns inline digest validation; this stage owns external lookups.
pub(super) async fn validate_references(
    store: &dyn SessionStore,
    cache: &Mutex<Cache>,
    session: &SessionId,
    body: &SessionFactBody,
) -> TurnResult<()> {
    let SessionFactBody::ModelIntent { evidence, .. } = body else {
        return Ok(());
    };
    let mut references = SmallVec::<[Reference<'_>; 3]>::new();
    for (expected, part) in evidence.parts() {
        if let EvidencePart::Reference {
            seq,
            section,
            sha256,
            bytes,
        } = part
        {
            if *seq == 0 || *section != expected {
                return Err(TurnError::Invalid(
                    "invalid evidence reference sequence or section".into(),
                ));
            }
            references.push((*seq, *section, sha256, *bytes));
        }
    }
    if references.is_empty() {
        return Ok(());
    }
    references.sort_unstable_by_key(|part| part.0);
    let mut missing = SmallVec::<[&[Reference<'_>]; 3]>::new();
    {
        let mut cache = cache.lock().expect("evidence cache poisoned");
        for parts in references.chunk_by(|a, b| a.0 == b.0) {
            if let Some(original) = cache.0.get(&(session.clone(), parts[0].0)) {
                check(original, parts)?;
            } else {
                missing.push(parts);
            }
        }
    }
    for parts in missing {
        let seq = parts[0].0;
        let original = rsi_agent_store_protocol::EvidenceOriginal::read(store, session, seq)
            .await
            .map_err(resolve_error)?
            .into_digests();
        check(&original, parts)?;
        cache
            .lock()
            .expect("evidence cache poisoned")
            .0
            .insert((session.clone(), seq), original);
    }
    Ok(())
}

fn check(original: &EvidenceDigests, parts: &[Reference<'_>]) -> TurnResult<()> {
    for &(_, section, sha256, bytes) in parts {
        original
            .validate(section, sha256, bytes)
            .map_err(resolve_error)?;
    }
    Ok(())
}

fn resolve_error(error: rsi_agent_store_protocol::EvidenceResolveError) -> TurnError {
    match error {
        rsi_agent_store_protocol::EvidenceResolveError::Store(error) => turn_store_error(error),
        rsi_agent_store_protocol::EvidenceResolveError::Invalid(message) => {
            TurnError::Invalid(message.into())
        }
    }
}

const MAX_ORIGINALS: usize = 1024;
pub(super) struct Cache(hashlink::LruCache<(SessionId, u64), EvidenceDigests>);

impl Default for Cache {
    fn default() -> Self {
        Self(hashlink::LruCache::new(MAX_ORIGINALS))
    }
}

impl Cache {
    pub(super) fn remove_session(&mut self, session: &SessionId) {
        self.0.retain(|(id, _), _| id != session);
    }
}
