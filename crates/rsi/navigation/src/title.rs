use super::{
    ApiError, CallOrigin, Navigation, Result, SessionId, SessionMetadata, visible_summary,
};
use rsi_agent_session_protocol::TurnId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(super) enum TitleAttempt {
    Claimed { turn_id: TurnId },
    Settled,
}

impl Navigation {
    /// Polls one title request only after the attempt owns a durable claim.
    /// Dropping an interrupted request leaves the claim in place across restart.
    pub async fn generate_title(
        &self,
        session: &SessionId,
        turn: &TurnId,
        request: impl Future<Output = Option<String>> + Send,
    ) -> Result<bool> {
        let claim = TitleAttempt::Claimed {
            turn_id: turn.clone(),
        };
        let (_admission, protection) = {
            let _writer = self
                .writer
                .acquire()
                .await
                .map_err(|_| ApiError::ShuttingDown)?;
            let doc = self.document();
            let previous = doc.records.get(session);
            if previous.is_some_and(|row| {
                row.title.is_some() || row.title_attempt.is_some() || row.archived
            }) {
                return Ok(false);
            }
            // A queued title can outlive the Session that submitted it.
            let Some(summary) = visible_summary(self.store.session_summary(session).await)? else {
                return Ok(false);
            };
            let access = self.admit_metadata(&summary.header, &CallOrigin::Local)?;
            let metadata =
                previous.map_or_else(SessionMetadata::default, |row| row.metadata.clone());
            let change = doc.project_record(session, &metadata, Some(claim.clone()))?;
            drop(doc);
            self.publish(change).await?;
            access
        };

        let title = match &protection {
            Some(lease) => tokio::select! {
                biased;
                () = lease.cancelled() => None,
                title = request => title,
            },
            None => request.await,
        };
        let _writer = self
            .writer
            .acquire()
            .await
            .map_err(|_| ApiError::ShuttingDown)?;
        let doc = self.document();
        let Some(current) = doc
            .records
            .get(session)
            .filter(|row| row.title_attempt.as_ref() == Some(&claim) && row.title.is_none())
        else {
            // A manual edit or a completed purge superseded this request.
            return Ok(false);
        };
        let mut metadata = current.metadata.clone();
        metadata.title = title.filter(|value| {
            !current.archived
                && !protection
                    .as_ref()
                    .is_some_and(tokio_util::sync::CancellationToken::is_cancelled)
                && rsi_navigation_api::validate_title(value).is_ok()
        });
        let change = doc.project_record(session, &metadata, Some(TitleAttempt::Settled))?;
        drop(doc);
        self.publish(change).await?;
        Ok(metadata.title.is_some())
    }
}
