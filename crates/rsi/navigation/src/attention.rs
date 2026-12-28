use super::admission::Admission;
use super::{
    Arc, BTreeMap, ConfigValue, Deserialize, Mutex, PluginFactory, PreparedActivation, Result,
    activation, session_error,
};
use async_trait::async_trait;
use rsi_acp_protocol::{
    observation::Status as ExternalStatus,
    service::{ExternalConversations, ExternalConversationsContract},
};
use rsi_agent_turn_protocol::SessionActivityEvent;
use rsi_api_protocol::{
    ApiError, ApiRegistrarContract, CallOrigin, ConnectionDescriptionContract, HostEpoch,
    json_handler, measure_json,
};
use rsi_conversation::ConversationIdentity;
use rsi_meta::{ActivationPlan, ContainedEmitEventHandler};
use rsi_navigation_api::{
    attention::{
        Entry, MAXIMUM_ENTRIES, MAXIMUM_PAGE_BYTES, Mark, Operation, Page, Position, ReadAction,
        Reading, Status, Target,
    },
    revision,
};
use rsi_session_protocol::{ActivityStatus, SessionIngress, SessionIngressContract};

#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
struct Record {
    epoch: u64,
    completed: u64,
    read: u64,
    manual: bool,
    failed: bool,
}

impl Record {
    fn reading(self) -> Reading {
        Reading {
            unseen: self.completed > self.read,
            manual: self.manual,
            failed: self.failed,
        }
    }

    fn mark(&mut self, action: ReadAction, through: u64) {
        if action != ReadAction::Unread {
            self.read = self.read.max(through);
        }
        if action != ReadAction::Acknowledge {
            self.manual = action == ReadAction::Unread;
        }
    }
}

#[derive(Default, Debug)]
struct Records {
    rows: Mutex<BTreeMap<ConversationIdentity, Record>>,
    changes: tokio::sync::watch::Sender<()>,
}

impl ContainedEmitEventHandler<SessionActivityEvent> for Records {
    fn handle(&self, event: &SessionActivityEvent) {
        match event {
            SessionActivityEvent::TurnStarted { .. } => {
                self.changes.send_replace(());
            }
            SessionActivityEvent::TurnEnded {
                session,
                sequence,
                failed,
            } => {
                let mut records = self.rows.lock().expect("reading records");
                let record = records
                    .entry(ConversationIdentity::Native(session.clone()))
                    .or_default();
                if *sequence > record.completed {
                    record.completed = *sequence;
                    record.failed = *failed;
                    drop(records);
                    self.changes.send_replace(());
                }
            }
            SessionActivityEvent::Retired(session) => {
                if self
                    .rows
                    .lock()
                    .expect("reading records")
                    .remove(&ConversationIdentity::Native(session.clone()))
                    .is_some()
                {
                    self.changes.send_replace(());
                }
            }
        }
    }
}

#[derive(Debug)]
struct Attention {
    session: Arc<dyn SessionIngress>,
    external: Arc<dyn ExternalConversations>,
    epoch: HostEpoch,
    records: Arc<Records>,
    admission: Arc<Admission>,
}

fn native_entry(
    id: ConversationIdentity,
    record: Record,
    status: Status,
    running_subagents: u8,
    targets: Vec<Target>,
) -> Entry {
    Entry {
        position: Position {
            conversation: id,
            epoch: "0".into(),
            sequence: record.completed.to_string(),
        },
        reading: record.reading(),
        waiting_kind: targets.first().map(Target::waiting_kind),
        running_subagents: std::num::NonZeroU8::new(running_subagents),
        status,
        targets,
    }
}

// Sorted pages put every interaction first. Native Session and Turn IDs are
// unescaped ASCII, wider than ACP IDs and generations. The fixed allowances
// cover the envelope, row fields (including both decimal cursors), target
// tags and separators. Only opaque request IDs may expand sixfold in JSON.
fn page_fits(entries: &[Entry]) -> bool {
    use rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
    use rsi_session_protocol::ActivityRequest::{Approval, Question};

    let mut bytes = 128 + entries.len() * (384 + MAXIMUM_AGENT_IDENTIFIER_BYTES);
    for entry in entries
        .iter()
        .take_while(|row| row.status == Status::Waiting)
    {
        for target in &entry.targets {
            let request = match target {
                Target::Native {
                    request: Approval { request, .. } | Question { request, .. },
                }
                | Target::External { request, .. } => request,
            };
            bytes += 128 + MAXIMUM_AGENT_IDENTIFIER_BYTES + 6 * request.len();
        }
        if bytes > MAXIMUM_PAGE_BYTES {
            return false;
        }
    }
    true
}

fn fitting_prefix<T: serde::Serialize>(items: &[T], mut remaining: usize, complete: bool) -> usize {
    for (index, item) in items.iter().enumerate() {
        // A complete page ends with `false`, one byte longer than `true`.
        let extra = usize::from(index != 0) + usize::from(complete && index + 1 == items.len());
        let Ok(bytes) = measure_json(item, remaining.saturating_sub(extra)) else {
            return index;
        };
        remaining -= bytes + extra;
    }
    items.len()
}

impl Attention {
    async fn read(&self, origin: &CallOrigin) -> Result<Page> {
        let scoped = self.session.scoped(origin.clone());
        let native = scoped.activity().await.map_err(session_error)?;
        let external = self
            .external
            .residents()
            .await
            .map_err(|_| ApiError::Unavailable)?;
        let mut entries = self.residents(native.entries, external)?;
        let cold = self.cold_reminders(scoped.as_ref(), &entries).await?;
        entries.extend(cold);
        let page = self.page(entries, native.truncated)?;
        super::finish_scope(origin, &[])?;
        Ok(page)
    }

    fn residents(
        &self,
        native: Vec<rsi_session_protocol::SessionActivity>,
        external: Vec<rsi_acp_protocol::service::Resident>,
    ) -> Result<Vec<Entry>> {
        let mut entries = Vec::new();
        let records = self.records.rows.lock().expect("reading records");
        for row in native {
            let id = ConversationIdentity::Native(row.session);
            let record = records.get(&id).copied().unwrap_or_default();
            let status = if row.requests.is_empty() {
                match row.status {
                    ActivityStatus::Running => Status::Running,
                    ActivityStatus::Unknown => Status::Unknown,
                    ActivityStatus::Idle if row.running_subagents != 0 => Status::Running,
                    ActivityStatus::Idle if record.reading().unread() => Status::Unread,
                    ActivityStatus::Idle => continue,
                }
            } else {
                Status::Waiting
            };
            entries.push(native_entry(
                id,
                record,
                status,
                row.running_subagents,
                row.requests
                    .into_iter()
                    .map(|request| Target::Native { request })
                    .collect(),
            ));
        }
        for row in external {
            let status = if (!row.connected && row.snapshot.status != ExternalStatus::Closed)
                || row.snapshot.status == ExternalStatus::Unknown
            {
                Status::Unknown
            } else if !row.permissions.is_empty() {
                Status::Waiting
            } else if matches!(
                row.snapshot.status,
                ExternalStatus::Starting | ExternalStatus::Loading | ExternalStatus::Running
            ) {
                Status::Running
            } else {
                Status::Unread
            };
            let targets = if status == Status::Waiting {
                row.permissions
                    .into_iter()
                    .map(|permission| Target::External {
                        generation: permission.generation,
                        request: permission.id,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let id = ConversationIdentity::External(row.snapshot.id);
            let epoch = row.snapshot.epoch;
            let sequence = revision(&row.sequence)?;
            let saved = records.get(&id).filter(|record| record.epoch == epoch);
            let reading = Reading {
                manual: saved.is_some_and(|record| record.manual),
                unseen: sequence > saved.map_or(0, |record| record.read),
                failed: row.failed,
            };
            if status == Status::Unread && !reading.unread() {
                continue;
            }
            entries.push(Entry {
                reading,
                position: Position {
                    conversation: id,
                    epoch: epoch.to_string(),
                    sequence: row.sequence,
                },
                status,
                waiting_kind: targets.first().map(Target::waiting_kind),
                running_subagents: None,
                targets,
            });
        }

        Ok(entries)
    }

    async fn cold_reminders(
        &self,
        scoped: &dyn rsi_session_protocol::SessionService,
        entries: &[Entry],
    ) -> Result<Vec<Entry>> {
        // Unread residents compete with cold reminders by identity. Only higher
        // priorities have guaranteed places. One extra row proves truncation.
        let mut needed = MAXIMUM_ENTRIES + 1;
        let mut managed = Vec::with_capacity(entries.len());
        for entry in entries {
            if entry.status != Status::Unread {
                needed -= 1;
                if needed == 0 {
                    return Ok(Vec::new());
                }
            }
            if let ConversationIdentity::Native(session) = &entry.position.conversation {
                managed.push(session);
            }
        }
        managed.sort_unstable();
        let mut after = None;
        let mut cold = Vec::new();
        let mut batch = Vec::new();
        let mut limit = needed.min(64);
        loop {
            use std::ops::Bound::{Excluded, Unbounded};
            batch.clear();
            batch.extend(
                self.records
                    .rows
                    .lock()
                    .expect("reading records")
                    .range((after.as_ref().map_or(Unbounded, Excluded), Unbounded))
                    .filter_map(|(id, record)| match id {
                        ConversationIdentity::Native(session)
                            if record.reading().unread()
                                && managed.binary_search(&session).is_err() =>
                        {
                            Some(session.clone())
                        }
                        _ => None,
                    })
                    .take(limit),
            );
            if batch.is_empty() {
                break;
            }
            let visible = scoped
                .visible_activity_sessions(&batch)
                .await
                .map_err(session_error)?;
            let previous = cold.len();
            let records = self.records.rows.lock().expect("reading records");
            for session in visible {
                let id = ConversationIdentity::Native(session);
                if let Some(record) = records.get(&id).filter(|r| r.reading().unread()) {
                    cold.push(native_entry(id, *record, Status::Unread, 0, Vec::new()));
                }
            }
            if batch.len() < limit || cold.len() >= needed {
                break;
            }
            // Keep scanning full batches across inaccessible or retired rows.
            limit = if cold.len() - previous == batch.len() {
                (needed - cold.len()).min(64)
            } else {
                64
            };
            after = batch.pop().map(ConversationIdentity::Native);
        }
        Ok(cold)
    }

    fn page(&self, mut entries: Vec<Entry>, mut truncated: bool) -> Result<Page> {
        entries.sort_unstable_by(|a, b| {
            (&a.status, &a.position.conversation).cmp(&(&b.status, &b.position.conversation))
        });
        if entries.len() > MAXIMUM_ENTRIES {
            truncated = true;
            entries.truncate(MAXIMUM_ENTRIES);
        }
        let mut page = Page {
            host_epoch: self.epoch.clone(),
            entries: Vec::new(),
            truncated: true,
        };
        if !page_fits(&entries) {
            let room = MAXIMUM_PAGE_BYTES - measure_json(&page, MAXIMUM_PAGE_BYTES)?;
            let keep = fitting_prefix(&entries, room, !truncated);
            if keep == 0 {
                let complete = entries.len() == 1 && !truncated;
                entries.truncate(1);
                let first = &mut entries[0];
                let mut targets = std::mem::take(&mut first.targets);
                // A single escaped approval ID can occupy 24 KiB. Keep whole routing tuples.
                let available = room - measure_json(first, room)?;
                targets.truncate(fitting_prefix(&targets, available, complete));
                first.targets = targets;
                truncated = true;
            } else if keep < entries.len() {
                entries.truncate(keep);
                truncated = true;
            }
        }
        page.truncated = truncated;
        page.entries = entries;
        Ok(page)
    }

    async fn mark(&self, origin: CallOrigin, request: Mark) -> Result<Position> {
        let (epoch, through) = request.position.coordinates()?;
        if request.host_epoch != self.epoch {
            return Err(ApiError::Invalid("attention Host changed".into()));
        }
        let mut position = request.position;
        let current = match &position.conversation {
            ConversationIdentity::Native(id) => {
                self.session
                    .scoped(origin.clone())
                    .read_summary(id)
                    .await
                    .map_err(session_error)?
                    .durable_fact_seq
            }
            ConversationIdentity::External(id) => {
                let row = self
                    .external
                    .residents()
                    .await
                    .map_err(|_| ApiError::Unavailable)?
                    .into_iter()
                    .find(|row| &row.snapshot.id == id && row.snapshot.epoch == epoch)
                    .ok_or_else(|| ApiError::Invalid("attention source changed".into()))?;
                revision(&row.sequence)?
            }
        };
        super::finish_scope(&origin, &[])?;
        let mut records = self.records.rows.lock().expect("reading records");
        let previous = records.get(&position.conversation).copied();
        if through > current
            || matches!(position.conversation, ConversationIdentity::Native(_))
                && through > previous.map_or(0, |r| r.completed)
        {
            return Err(ApiError::Invalid(
                "attention position is in the future".into(),
            ));
        }
        let mut record = previous.filter(|r| r.epoch == epoch).unwrap_or(Record {
            epoch,
            ..Record::default()
        });
        record.mark(request.action, through);
        let retained =
            (record.completed != 0 || record.read != 0 || record.manual).then_some(record);
        if previous != retained {
            if let Some(retained) = retained {
                records.insert(position.conversation.clone(), retained);
            } else {
                records.remove(&position.conversation);
            }
            drop(records);
            self.records.changes.send_replace(());
        }
        if record.read > through {
            position.sequence = record.read.to_string();
        }
        Ok(position)
    }
}

#[derive(Debug)]
struct Follow {
    owner: Arc<Attention>,
    execution: rsi_meta::Execution,
}

#[async_trait]
impl rsi_api_protocol::ApiHandler for Follow {
    async fn invoke(
        &self,
        context: rsi_api_protocol::ApiContext,
        input: rsi_api_protocol::RetainedBytes,
        output: rsi_api_protocol::ApiResponseCapacity,
    ) -> Result<rsi_api_protocol::ApiOutput> {
        use rsi_api_protocol::{ApiMessage, ApiOutput, ApiResponseCapacity, ApiStream};
        rsi_counters::observe!(Serialization);
        serde_json::from_slice::<()>(input.as_bytes())
            .map_err(|_| ApiError::Invalid("invalid attention subscription".into()))?;
        let ApiResponseCapacity::Subscription { budget, maximum } = output else {
            return Err(ApiError::Backend(
                "attention subscription admission required".into(),
            ));
        };
        let owner = self.owner.clone();
        let execution = self.execution.clone();
        let mut changes = owner.records.changes.subscribe();
        Ok(ApiOutput::Stream(ApiStream::new(
            async_stream::try_stream! {
                let mut last = None;
                let mut seconds = 1;
                loop {
                    let page = owner.read(&context.origin).await?;
                    if last.as_ref() != Some(&page) {
                        let json = budget.encode(&page, maximum)?;
                        last = Some(page);
                        yield ApiMessage { json, binary: None };
                        seconds = 1;
                    }
                    // Other activity owners expose current state without a change signal.
                    tokio::select! {
                        () = context.retiring.cancelled() => break,
                        result = changes.changed() => { if result.is_err() { break; } },
                        () = execution.sleep(std::time::Duration::from_secs(seconds)) => {
                            seconds = (seconds * 2).min(8);
                        },
                    }
                }
            },
        )))
    }
}

/// Host owner of shared, generation-local Session reminders.
#[derive(Clone, Debug, Default)]
pub struct AttentionFactory;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(serde::Serialize)]
enum Never {}
#[async_trait]
impl PluginFactory for AttentionFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(rsi_meta::MetaError::InvalidInput(
                "attention accepts no configuration".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<SessionIngressContract>()
            .requiring_local::<ExternalConversationsContract>()
            .requiring_local::<ConnectionDescriptionContract>()
            .requiring_local::<ApiRegistrarContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let records = Arc::new(Records::default());
        plan.context()
            .on_contained_emit::<SessionActivityEvent, _>(
                records.clone(),
                rsi_meta::LocalEventOptions::default(),
            )?;
        let owner = Arc::new(Attention {
            session: plan.local::<SessionIngressContract>()?,
            external: plan.local::<ExternalConversationsContract>()?,
            epoch: plan
                .local::<ConnectionDescriptionContract>()?
                .host_epoch
                .clone(),
            records,
            admission: Admission::new(2, plan.context().runtime().execution().clone()),
        });
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let read = owner.clone();
        let read = registrar
            .register(
                Operation::Read.spec(),
                json_handler(move |context, _: Empty| {
                    let read = read.clone();
                    async move {
                        read.admission
                            .clone()
                            .run_read(move || {
                                Box::pin(async move { read.read(&context.origin).await })
                            })?
                            .await
                            .map(Ok::<_, Never>)
                    }
                }),
            )
            .map_err(activation)?;
        let follow = registrar
            .register(
                Operation::Follow.spec(),
                Arc::new(Follow {
                    owner: owner.clone(),
                    execution: plan.context().runtime().execution().clone(),
                }),
            )
            .map_err(activation)?;
        let write = owner.clone();
        let write = registrar
            .register(
                Operation::Mark.spec(),
                json_handler(move |context, request: Mark| {
                    let write = write.clone();
                    async move {
                        write
                            .admission
                            .run_mutation(|| {
                                let write = write.clone();
                                Box::pin(async move { write.mark(context.origin, request).await })
                            })?
                            .await
                            .map(Ok::<_, Never>)
                    }
                }),
            )
            .map_err(activation)?;
        plan.defer(
            "drain attention navigation",
            Box::new(move || {
                Box::pin(async move {
                    futures_util::join!(
                        owner.admission.close(),
                        read.close(),
                        follow.close(),
                        write.close()
                    );
                    Ok(())
                })
            }),
        )
    }
}

#[cfg(test)]
#[path = "attention_tests.rs"]
mod tests;
