use super::{
    HandleState, LocalSessionHandle, ObservationCursor, Result, SessionError, map_turn_error,
};
use futures_util::StreamExt as _;
use rsi_agent_composition_protocol::{SessionProjectionAdapter, SessionProjectionContext};
use rsi_agent_session_protocol::{CommandRevision, ProjectionCursor};
use rsi_session_protocol::{ProjectionSnapshot, ProjectionStream};
use std::{sync::Arc, time::Duration};

fn generation_progress(value: &ProjectionSnapshot) -> (bool, Option<String>) {
    let snapshot = value.snapshot();
    (
        snapshot.generation_rebuilding(),
        snapshot.generation_rejection().map(str::to_owned),
    )
}

impl LocalSessionHandle {
    pub(super) fn projection_changed(&self) {
        if let Some(draft) = &self.draft {
            draft.changes.send_replace(());
            draft.lease.changed(self);
        }
    }

    async fn capture_projection(
        &self,
        observed: Option<ObservationCursor>,
    ) -> Result<ProjectionSnapshot> {
        let _draft = self.begin_draft_activity()?;
        let reservation = self.services.projection_retention.reserve_capture()?;
        let cancellation = self.services.projection_stopped.child_token();
        let _guard = cancellation.clone().drop_guard();
        let deadline = self
            .services
            .execution
            .deadline_after(Duration::from_secs(30));
        let capture = async {
            let captured = {
                let state = self.reconciled_state().await?;
                if let HandleState::Fresh(draft) = &*state {
                    let CommandRevision::Draft { revision } = draft.revision() else {
                        unreachable!("draft revision")
                    };
                    let context = SessionProjectionContext::new(
                        Arc::clone(draft.header()),
                        ProjectionCursor::Draft { revision },
                        draft.baseline().draft_views(),
                    )
                    .map_err(|error| SessionError::Invalid(error.to_string()))?;
                    let adapter = SessionProjectionAdapter::new(draft.composition().clone());
                    Some((adapter, context))
                } else {
                    None
                }
            };
            let snapshot = if let Some((adapter, context)) = captured {
                adapter
                    .snapshot(&context, &self.services.execution, cancellation.clone())
                    .await
                    .map_err(|error| SessionError::Invalid(error.to_string()))?
            } else {
                self.services
                    .projection_service
                    .projection_snapshot(self.session_id(), observed)
                    .await
                    .map_err(map_turn_error)?
            };
            reservation.retain(snapshot)
        };
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(SessionError::ShuttingDown),
            result = deadline.timeout(capture) => result.map_err(|_| {
                SessionError::Backend("Session projection capture deadline elapsed".into())
            })?,
        }
    }

    pub(super) async fn projection_stream(&self) -> Result<ProjectionStream> {
        let (read, _admission) = self.begin_stream()?;
        let mut draft_changes = self.draft.as_ref().map(|draft| draft.changes.subscribe());
        let mut durable_changes = self
            .services
            .projection_service
            .watch_projection_changes(self.session_id())
            .map_err(map_turn_error)?;
        let initial = tokio::select! {
            biased;
            () = read.activity.retiring().cancelled() => return Err(SessionError::ShuttingDown),
            result = self.capture_projection(None) => result?,
        };
        let header = initial.snapshot().header_sha256().to_owned();
        let mut cursor = initial.snapshot().cursor();
        let mut progress = generation_progress(&initial);
        let handle = self.clone();
        Ok(self.guard_stream(read, async_stream::try_stream! {
            yield initial;
            loop {
                let mut observed = tokio::select! {
                    biased;
                    Some(changed) = futures_util::future::OptionFuture::from(draft_changes.as_mut().map(tokio::sync::watch::Receiver::changed)) => {
                        if changed.is_err() { break; }
                        None
                    }
                    changed = durable_changes.next() => match changed {
                        Some(head) => head,
                        None => break,
                    },
                };
                if let (Some(minimum), ProjectionCursor::Durable { fact_seq, control_seq }) =
                    (&mut observed, cursor)
                {
                    if minimum.fact_seq <= fact_seq && minimum.control_seq <= control_seq {
                        let current = handle.services.turns.generation_status(handle.session_id()).await
                            .map_err(map_turn_error)?
                            .map(|status| (status.rebuilding, status.rejection))
                            .unwrap_or_default();
                        if current == progress { continue; }
                    }
                    minimum.fact_seq = minimum.fact_seq.max(fact_seq);
                    minimum.control_seq = minimum.control_seq.max(control_seq);
                }
                // Mark before capture: a mutation during the callback remains unseen.
                if let Some(changes) = &mut draft_changes { changes.mark_unchanged(); }
                let next = handle.capture_projection(observed).await?;
                if rsi_counters::observe!(Verification, next.snapshot().header_sha256() != header) { break; }
                let next_cursor = next.snapshot().cursor();
                if !next_cursor.can_follow(cursor) {
                    Err(SessionError::Backend("Session projection cursor regressed".into()))?;
                }
                let next_progress = generation_progress(&next);
                if next_cursor != cursor || next_progress != progress {
                    cursor = next_cursor;
                    progress = next_progress;
                    yield next;
                }
            }
        }))
    }
}
