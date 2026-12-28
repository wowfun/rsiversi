//! Single-turn reads against the existing acceptance index.
use super::{
    Connection, ControlFlow, PagedIndexCache, Path, Result, SessionId, StoreError, session_log,
    visit_fact_positions_forward,
};
use rsi_agent_store_protocol::{MAXIMUM_STORE_FACT_PAGE_BYTES, StoreTurnExcerpt};
use session_log::{FactReadMode, SessionLogState};

fn imported(
    tx: &Connection,
    id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
) -> Result<u64> {
    let index = &state.index;
    if index.page_bounds.is_empty()
        || index
            .turns
            .first()
            .is_some_and(|turn| turn.accepted_seq == 1)
    {
        return Ok(index.imported_prefix(state.durable_seq));
    }
    for page_seq in 0..index.page_bounds.len() {
        let page = cache.get_or_load_page_by_seq(tx, id, &index.page_bounds, page_seq)?;
        let first = page
            .turns
            .first()
            .map(|turn| turn.accepted_seq)
            .into_iter()
            .chain(page.command_facts.first().map(|command| command.seq))
            .min();
        if let Some(seq) = first {
            return Ok(seq.saturating_sub(1));
        }
    }
    Ok(index.imported_prefix(state.durable_seq))
}

pub(super) fn earlier(
    tx: &Connection,
    id: &SessionId,
    state: &SessionLogState,
    cache: &mut PagedIndexCache,
    first: u64,
) -> Result<u64> {
    let imports = imported(tx, id, state, cache)?;
    if first <= imports {
        return Ok(first - 1);
    }
    // If the window starts with an idle command, its next Turn still owns
    // the first rail mark. An ordinary window stops at the first metadata row.
    let mut ordinal = u64::from(state.index.next_turn_ord()?);
    visit_fact_positions_forward(
        tx,
        id,
        &state.index,
        cache,
        first,
        state.durable_seq,
        |position| {
            if let Some(ord) = position.meta.turn_ord() {
                ordinal = ord as u64;
                return Ok(ControlFlow::Break(()));
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok(imports + ordinal)
}

pub(super) fn read(
    root: &Path,
    tx: &Connection,
    id: &SessionId,
    state: &SessionLogState,
    number: u64,
) -> Result<StoreTurnExcerpt> {
    let mut cache = PagedIndexCache::default();
    let imports = imported(tx, id, state, &mut cache)?;
    if number <= imports {
        let prompt =
            session_log::read_facts_admitted(root, tx, id, state, &mut cache, &[number])?.pop();
        return Ok(StoreTurnExcerpt {
            seq: number,
            prompt,
            response: None,
        });
    }
    let index = &state.index;
    let ordinal = number - imports - 1;
    if ordinal >= u64::from(index.next_turn_ord()?) {
        return Err(StoreError::Invalid("Turn number exceeds history".into()));
    }
    let ordinal = usize::try_from(ordinal).expect("ordinal fits the Turn index");
    let (seq, terminal) = cache.map_turn(tx, id, index, ordinal, |turn| {
        (turn.accepted_seq, turn.terminal_seq)
    })?;
    let mut excerpt = StoreTurnExcerpt {
        seq,
        prompt: None,
        response: None,
    };
    let mut range = seq..=terminal.unwrap_or(state.durable_seq);
    let mut selected = Vec::new();
    // Start with the acceptance/claim and settlement/step/terminal edges. Widen
    // only for an automated turn or one with trailing non-text operations.
    let mut limit = 2;
    // Once the Human input is known, work back from settlement. This skips
    // the middle of a long Tool run whenever both edges supply the preview.
    while !range.is_empty() {
        let reverse = excerpt.prompt.is_some();
        let mut bytes = 0;
        selected.clear();
        while selected.len() < limit && !range.is_empty() {
            let candidate = if reverse {
                *range.end()
            } else {
                *range.start()
            };
            let (meta, source) = cache.locate_fact(tx, id, index, candidate)?;
            if meta.turn_ord() == Some(ordinal) {
                if !selected.is_empty()
                    && meta.logical_bytes() > MAXIMUM_STORE_FACT_PAGE_BYTES - bytes
                {
                    break;
                }
                bytes += meta.logical_bytes();
                selected.push(session_log::FactPosition {
                    seq: candidate,
                    meta,
                    source,
                });
            }
            if reverse {
                range.next_back();
            } else {
                range.next();
            }
        }
        if reverse {
            selected.reverse();
        }
        let page = session_log::read_fact_positions(
            &mut session_log::FactReader::new(root, tx),
            id,
            state.view(),
            &mut cache,
            &selected,
            FactReadMode::Outline,
        )?;
        let mut found_response = false;
        for fact in page {
            if !reverse && excerpt.prompt.is_none() && StoreTurnExcerpt::is_prompt(&fact) {
                excerpt.prompt = Some(fact);
            } else if terminal.is_some() && StoreTurnExcerpt::is_response(&fact) {
                excerpt.response = Some(fact);
                found_response = true;
            }
        }
        if (reverse && found_response) || (terminal.is_none() && excerpt.prompt.is_some()) {
            break;
        }
        limit = if !reverse && excerpt.prompt.is_some() {
            3
        } else {
            rsi_agent_session_protocol::MAXIMUM_FACTS_PER_READ
        };
    }
    Ok(excerpt)
}
