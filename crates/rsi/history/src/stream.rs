use super::{
    CancellationToken, HistoryAuthority, ProductHistorySearch, Reply, check, invalid, source,
};
use rsi_api_protocol::{
    ApiContext, ApiHandler, ApiMessage, ApiOutput, ApiResponseCapacity, ApiStream, Result,
    RetainedBytes,
};
use rsi_execution::{ExecutionCoordinates, ExecutionResolver};
use rsi_history_api::{SEARCH_BATCH, SearchFrame, SearchRequest};
use std::{collections::BTreeMap, sync::Arc};

/// A page discloses both matches and aggregate progress. Retain every scoped
/// protection and one publication check per execution location for that page.
pub(super) struct Publication {
    coordinates: Vec<ExecutionCoordinates>,
    protected: Vec<CancellationToken>,
}
impl Publication {
    pub(super) fn new(owners: Vec<source::Source>) -> Self {
        let mut locations = BTreeMap::new();
        let mut protected = Vec::new();
        for owner in owners {
            if let Some(token) = owner.protection {
                protected.push(token);
            }
            let location = owner.coordinates.location();
            if !locations.contains_key(location) {
                locations.insert(location.clone(), owner.coordinates);
            }
        }
        Self {
            coordinates: locations.into_values().collect(),
            protected,
        }
    }

    pub(super) fn check(
        &self,
        authority: &HistoryAuthority,
        resolver: &dyn ExecutionResolver,
    ) -> Result<()> {
        authority.check_revocation()?;
        for coordinates in &self.coordinates {
            authority.recheck(resolver, coordinates)?;
        }
        for token in &self.protected {
            source::check_protection(Some(token))?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct SearchHandler(pub(super) Arc<ProductHistorySearch>);

#[async_trait::async_trait]
impl ApiHandler for SearchHandler {
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput> {
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(invalid("expected a search subscription"));
        };
        let request = serde_json::from_slice::<SearchRequest>(input.as_bytes())
            .map_err(invalid)?
            .into_query()?;
        let authority = HistoryAuthority::Caller(context.origin);
        let ((reply, publication), authority) = self
            .0
            .dispatch(
                false,
                context.retiring.clone(),
                move |owner, stop| async move {
                    let results = owner.authorized_query(&authority, request, &stop).await?;
                    Ok((results, authority))
                },
            )
            .await?;
        let resolver = self.0.resolver.clone();
        let stop = self.0.stop.clone();
        let stream = frames(reply, move |frame| {
            let json = budget.encode(frame, maximum)?;
            check(&context.retiring)?;
            check(&stop)?;
            publication.check(&authority, resolver.as_ref())?;
            Ok(ApiMessage { json, binary: None })
        });
        Ok(ApiOutput::Stream(ApiStream::new(
            futures_util::stream::iter(stream),
        )))
    }
}

/// Pull one batch at a time. Failed publication ends the page before any
/// remaining candidates or coverage data can be observed.
pub(super) fn frames<T>(
    reply: Reply,
    mut publish: impl FnMut(&SearchFrame) -> Result<T>,
) -> impl Iterator<Item = Result<T>> {
    let (matches, terminal) = match reply {
        Reply::Matches {
            matches,
            progress,
            next,
        } => (matches, SearchFrame::Done { progress, next }),
        Reply::Stale { reason } => (Vec::new(), SearchFrame::Stale { reason }),
        _ => unreachable!("a search returns a result page or an invalidated continuation"),
    };
    let mut matches = matches.into_iter();
    let mut terminal = Some(terminal);
    std::iter::from_fn(move || {
        terminal.as_ref()?;
        let frame = if matches.len() == 0 {
            terminal.take()?
        } else {
            SearchFrame::Matches {
                matches: matches.by_ref().take(SEARCH_BATCH).collect(),
            }
        };
        let item = publish(&frame);
        if item.is_err() {
            terminal = None;
        }
        Some(item)
    })
}
