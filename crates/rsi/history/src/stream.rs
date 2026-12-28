use super::{
    CancellationToken, HistoryAuthority, ProductHistorySearch, Reply, check, invalid, source,
};
use rsi_agent_session_protocol::SessionId;
use rsi_api_protocol::{
    ApiContext, ApiHandler, ApiMessage, ApiOutput, ApiResponseCapacity, ApiStream, Result,
    RetainedBytes,
};
use rsi_execution::{ExecutionCoordinates, ExecutionLocation, ExecutionResolver};
use rsi_history_api::{Match, SEARCH_BATCH, SearchFrame, SearchRequest, SessionLabel};
use rsi_navigation::NavigationContract;
use std::{collections::BTreeMap, sync::Arc};

/// A page discloses both matches and aggregate progress. Retain every scoped
/// protection and one publication check per execution location for that page.
#[derive(Default)]
pub(super) struct Publication {
    locations: BTreeMap<ExecutionLocation, ExecutionCoordinates>,
    protected: BTreeMap<usize, CancellationToken>,
}
impl Publication {
    pub(super) fn admit(
        &mut self,
        index: usize,
        coordinates: &ExecutionCoordinates,
        protection: Option<CancellationToken>,
    ) {
        if let Some(token) = protection {
            self.protected.insert(index, token);
        }
        let location = coordinates.location();
        if !self.locations.contains_key(location) {
            self.locations.insert(location.clone(), coordinates.clone());
        }
    }

    pub(super) fn protection(&self, index: usize) -> Option<&CancellationToken> {
        self.protected.get(&index)
    }

    pub(super) fn check(
        &self,
        authority: &HistoryAuthority,
        resolver: &dyn ExecutionResolver,
    ) -> Result<()> {
        authority.check_revocation()?;
        for coordinates in self.locations.values() {
            authority.recheck(resolver, coordinates)?;
        }
        for token in self.protected.values() {
            source::check_protection(Some(token))?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct SearchHandler {
    pub(super) owner: Arc<ProductHistorySearch>,
    pub(super) context: rsi_meta::Context,
}

impl SearchHandler {
    async fn labels(&self, reply: &Reply) -> BTreeMap<SessionId, SessionLabel> {
        let Reply::Matches { matches, .. } = reply else {
            return BTreeMap::new();
        };
        let mut ids: Vec<_> = matches
            .iter()
            .filter_map(Match::native_session)
            .cloned()
            .collect();
        if ids.is_empty() {
            return BTreeMap::new();
        }
        let Some(navigation) = self.context.lookup_local::<NavigationContract>() else {
            return BTreeMap::new();
        };
        ids.sort_unstable();
        ids.dedup();
        let labels = navigation.labels_for_visible_sessions(&ids).await;
        ids.into_iter()
            .zip(labels)
            .map(|(id, (title, archived))| (id, SessionLabel { title, archived }))
            .collect()
    }
}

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
            .owner
            .dispatch(
                false,
                context.retiring.clone(),
                move |owner, stop| async move {
                    let results = owner.authorized_query(&authority, request, &stop).await?;
                    Ok((results, authority))
                },
            )
            .await?;
        let resolver = self.owner.resolver.clone();
        let stop = self.owner.stop.clone();
        let labels = self.labels(&reply).await;
        let stream = frames(reply, labels, move |frame| {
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
    mut labels: BTreeMap<SessionId, SessionLabel>,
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
            let matches: Vec<_> = matches.by_ref().take(SEARCH_BATCH).collect();
            let labels = matches
                .iter()
                .filter_map(Match::native_session)
                .filter_map(|session| labels.remove_entry(session))
                .collect();
            SearchFrame::Matches { matches, labels }
        };
        let item = publish(&frame);
        if item.is_err() {
            terminal = None;
        }
        Some(item)
    })
}

#[test]
fn publication_shares_one_location_check_but_keeps_each_protected_row() {
    let mut visible = Publication::default();
    let local = |path| ExecutionCoordinates::new(ExecutionLocation::Local, path).unwrap();
    let remote = ExecutionCoordinates::new(
        ExecutionLocation::Ssh {
            target: rsi_execution::ExecutionTargetId::parse("a".repeat(32)).unwrap(),
        },
        "/remote",
    )
    .unwrap();
    let revoked = CancellationToken::new();
    visible.admit(0, &local("/one"), None);
    visible.admit(1, &local("/two"), Some(revoked.clone()));
    visible.admit(2, &remote, None);
    visible.admit(3, &local("/two"), Some(CancellationToken::new()));
    assert_eq!(visible.locations.len(), 2);
    assert!(visible.protection(0).is_none());
    assert!(visible.protection(2).is_none());
    revoked.cancel();
    assert!(visible.protection(1).unwrap().is_cancelled());
    assert!(!visible.protection(3).unwrap().is_cancelled());
}
