//! Validated durable data and effect-free timer arithmetic.
use rsi_agent_session_protocol::{ContinuationInput, DomainRequestId, MessageId, SessionId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const MIN_INTERVAL_MS: u64 = 60_000;
const MAXIMUM_REMINDERS: usize = 16;
/// Maximum number of confirmed deliveries retained for each reminder.
pub const DELIVERY_HISTORY_LIMIT: usize = 20;
const OWNER: &str = "schedule";

/// Relative, absolute or calendar-based timer requested by the caller.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleRule {
    /// One occurrence after a positive delay.
    After {
        /// Milliseconds from creation.
        delay_ms: u64,
    },
    /// One occurrence at an absolute future UTC instant.
    At {
        /// Unix milliseconds.
        at_ms: u64,
    },
    /// One occurrence at a local civil minute in an explicit zone.
    AtLocal {
        /// ISO local date.
        date: String,
        /// Local HH:MM clock.
        time: String,
        /// IANA time zone.
        time_zone: String,
    },
    /// Fixed-rate occurrences anchored at creation.
    Every {
        /// Interval, at least one minute.
        interval_ms: u64,
    },
    /// Daily calendar rule. Stored as every weekday.
    Daily {
        /// Local HH:MM clock.
        time: String,
        /// IANA time zone.
        time_zone: String,
    },
    /// Five-field recurrence in an explicit IANA time zone.
    Cron(Box<crate::CronSchedule>),
    /// One or more local weekdays.
    Weekly {
        /// Local HH:MM clock.
        time: String,
        /// IANA time zone.
        time_zone: String,
        /// Monday bit 0 through Sunday bit 6.
        weekdays_mask: u8,
    },
    /// One local day each month, skipping absent dates.
    Monthly {
        /// Local HH:MM clock.
        time: String,
        /// IANA time zone.
        time_zone: String,
        /// Day of month (1–31).
        day: u8,
    },
    /// Two-line RFC 5545 recurrence.
    #[serde(rename = "rrule")]
    RRule(Box<crate::RRule>),
}

fn valid_deadline(ms: u64) -> bool {
    ms <= jiff::Timestamp::MAX.as_millisecond().cast_unsigned()
}

impl ScheduleRule {
    /// Resolve a new calendar entry at the owner's clock.
    ///
    /// # Errors
    /// Rejects unsupported intervals, invalid civil times and exhausted rules.
    pub fn resolve(self, now_ms: u64) -> Result<(u64, Recurrence), String> {
        self.resolve_for(now_ms, None)
    }

    fn resolve_for(
        self,
        now_ms: u64,
        current: Option<&Reminder>,
    ) -> Result<(u64, Recurrence), String> {
        let recurrence = match self {
            Self::After { delay_ms } => {
                let at_ms = now_ms
                    .checked_add(delay_ms)
                    .ok_or("Schedule time overflow")?;
                return Self::At { at_ms }.resolve(now_ms);
            }
            Self::At { at_ms } => {
                if at_ms <= now_ms || !valid_deadline(at_ms) {
                    return Err("Choose a future time within the supported calendar".into());
                }
                return Ok((at_ms, Recurrence::Once));
            }
            Self::AtLocal {
                date,
                time,
                time_zone,
            } => {
                let date =
                    jiff::civil::Date::strptime("%Y-%m-%d", date).map_err(|e| e.to_string())?;
                let time = jiff::civil::Time::strptime("%H:%M", time).map_err(|e| e.to_string())?;
                let zone = crate::cron::time_zone(&time_zone)?;
                let at_ms = crate::rrule::instant(&zone, date.to_datetime(time))
                    .and_then(|v| u64::try_from(v).ok())
                    .ok_or("Choose a real local time")?;
                return Self::At { at_ms }.resolve(now_ms);
            }
            Self::Every { interval_ms } if interval_ms >= MIN_INTERVAL_MS => {
                Recurrence::Every { interval_ms }
            }
            Self::Daily { time, time_zone } => Recurrence::Weekly {
                time,
                time_zone,
                weekdays_mask: 127,
            },
            Self::Weekly {
                time,
                time_zone,
                weekdays_mask,
            } => Recurrence::Weekly {
                time,
                time_zone,
                weekdays_mask,
            },
            Self::Monthly {
                time,
                time_zone,
                day,
            } => Recurrence::Monthly {
                time,
                time_zone,
                day,
            },
            Self::Cron(cron) => Recurrence::Cron(cron),
            Self::RRule(rule) => Recurrence::RRule(rule),
            Self::Every { .. } => return Err("Use an interval of at least one minute".into()),
        };
        // A finite calendar can have a committed catch-up but no later occurrence.
        if let Some(existing) = current
            && recurrence == existing.recurrence
        {
            return Ok((existing.due_ms, recurrence));
        }
        let due = recurrence
            .next(now_ms, now_ms)?
            .ok_or("Schedule has no future occurrence in the supported calendar")?;
        Ok((due, recurrence))
    }
}

/// Recurrence retained after the first UTC deadline has been resolved.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum Recurrence {
    /// A single deadline.
    Once,
    /// Fixed interval from the first deadline.
    Every {
        /// Interval between occurrences in milliseconds.
        interval_ms: u64,
    },
    /// Civil-time recurrence in its selected zone.
    Cron(Box<crate::CronSchedule>),
    /// One or more local weekdays.
    Weekly {
        /// Local HH:MM clock.
        time: String,
        /// IANA time zone.
        time_zone: String,
        /// Monday bit 0 through Sunday bit 6.
        weekdays_mask: u8,
    },
    /// One local day each month, skipping absent dates.
    Monthly {
        /// Local HH:MM clock.
        time: String,
        /// IANA time zone.
        time_zone: String,
        /// Day of month (1–31).
        day: u8,
    },
    /// Two-line RFC 5545 recurrence.
    #[serde(rename = "rrule")]
    RRule(Box<crate::RRule>),
}
impl Recurrence {
    fn wall_clock(&self) -> Result<crate::cron::Calendar, String> {
        match self {
            Self::Weekly {
                time,
                time_zone,
                weekdays_mask,
            } => crate::cron::Calendar::wall_clock(time, time_zone, None, *weekdays_mask),
            Self::Monthly {
                time,
                time_zone,
                day,
            } => crate::cron::Calendar::wall_clock(time, time_zone, Some(*day), 127),
            _ => unreachable!("weekly and monthly clock"),
        }
    }

    /// Latest actual occurrence, coalescing all missed deliveries.
    ///
    /// # Errors
    /// Rejects invalid calendar fields.
    pub fn latest_due(&self, due: u64, now: u64) -> Result<u64, String> {
        Ok(match self {
            Self::Once => due,
            Self::Every { interval_ms } => now - (now - due) % interval_ms,
            Self::Cron(cron) => cron.calendar.latest_due(now, due),
            Self::RRule(rule) => rule.latest_due(now, due),
            Self::Weekly { .. } | Self::Monthly { .. } => self.wall_clock()?.latest_due(now, due),
        })
    }
    /// First occurrence strictly after an observation.
    ///
    /// # Errors
    /// Rejects invalid calendar fields or timestamp overflow.
    pub fn next(&self, occurrence_ms: u64, now_ms: u64) -> Result<Option<u64>, String> {
        let now_ms = now_ms.max(occurrence_ms);
        Ok(match self {
            Self::Once => None,
            Self::Every { interval_ms } => {
                let next = self
                    .latest_due(occurrence_ms, now_ms)?
                    .checked_add(*interval_ms)
                    .ok_or("Schedule time overflow")?;
                valid_deadline(next).then_some(next)
            }
            Self::Cron(cron) => cron.calendar.next_after(now_ms),
            Self::RRule(rule) => rule.next_after(now_ms),
            Self::Weekly { .. } | Self::Monthly { .. } => self.wall_clock()?.next_after(now_ms),
        })
    }
}
/// Durable reminder. Active intent alone never authorizes a timer.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct Reminder {
    /// Stable logical identity.
    pub id: DomainRequestId,
    /// Optional display name independent of the instruction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Human-requested work, at most 2 KiB UTF-8.
    pub prompt: String,
    /// First scheduled UTC occurrence, retained for fixed-rate arithmetic.
    pub anchor_ms: u64,
    /// Next unaccepted occurrence.
    pub due_ms: u64,
    /// Rule for deadlines following the first occurrence.
    pub recurrence: Recurrence,
    /// Durable intent, independent of process-local arming.
    pub active: bool,
    /// The final occurrence has already been accepted.
    pub consumed: bool,
    /// Most recent automatic or operator delivery to the linked Session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_delivery: Option<ReminderDelivery>,
    /// Start a fresh Session per delivery and wait at least this many seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_session_interval_secs: Option<u32>,
}
/// Confirmed delivery. A missing target identifies the source Session.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct ReminderDelivery {
    /// Exact command or continuation message in the receiving Session.
    pub message_id: MessageId,
    /// UTC instant represented by this delivery.
    pub occurrence_ms: u64,
    /// UTC time of confirmed admission.
    pub delivered_ms: u64,
    /// Absent for operator runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime_round: Option<u64>,
    /// Present only when a fresh Session was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<SessionId>,
    /// Earliest UTC time when the next delivery may be admitted.
    pub available_ms: u64,
}
/// Validated at the owner after resolving an omitted destination.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReminderEdit {
    /// Replacement task title.
    pub title: Option<String>,
    /// Replacement instruction.
    pub prompt: Option<String>,
    /// Replacement recurrence or first occurrence.
    pub rule: Option<ScheduleRule>,
    /// Pause or resume.
    pub active: Option<bool>,
    /// Resolved delivery floor for fresh conversations.
    pub new_session_interval_secs: Option<u32>,
}
/// Result of applying an edit to a retained reminder.
#[derive(Debug)]
pub enum ReminderChange {
    /// The supplied values match the committed reminder.
    Unchanged,
    /// Only the title changed or an enabled reminder was paused.
    TitleOrPause,
    /// The calendar, delivery interval or resumed state changed.
    Updated,
    /// The old instruction can be retained by the delivery history owner.
    ReplacedPrompt(String),
}

impl Reminder {
    /// Preserve the committed occurrence on descriptive edits and equal cadences.
    ///
    /// # Errors
    /// Rejects consumed reminders and invalid authored values.
    pub fn apply(&mut self, patch: ReminderEdit, now_ms: u64) -> Result<ReminderChange, String> {
        if self.consumed {
            return Err("The reminder has ended".into());
        }
        let ReminderEdit {
            title,
            prompt: text,
            rule,
            active,
            new_session_interval_secs,
        } = patch;
        let title = title
            .map(valid_title)
            .transpose()?
            .filter(|value| Some(value) != self.title.as_ref());
        let text = text.filter(|value| value != &self.prompt);
        let active = active.filter(|value| *value != self.active);
        validate_interval(new_session_interval_secs)?;
        if let Some(text) = &text {
            prompt(text)?;
        }
        let timing = rule
            .map(|rule| rule.resolve_for(now_ms, Some(self)))
            .transpose()?
            .filter(|(due, recurrence)| *due != self.due_ms || *recurrence != self.recurrence);
        let delivery_changed = timing.is_some()
            || active == Some(true)
            || new_session_interval_secs != self.new_session_interval_secs;
        if let Some((due, recurrence)) = timing {
            self.anchor_ms = due;
            self.due_ms = due;
            self.recurrence = recurrence;
        } else if text.is_none()
            && title.is_none()
            && active.is_none()
            && new_session_interval_secs == self.new_session_interval_secs
        {
            return Ok(ReminderChange::Unchanged);
        }
        if title.is_some() {
            self.title = title;
        }
        self.new_session_interval_secs = new_session_interval_secs;
        if let Some(active) = active {
            self.active = active;
        }
        Ok(match text {
            Some(text) => ReminderChange::ReplacedPrompt(std::mem::replace(&mut self.prompt, text)),
            None if delivery_changed => ReminderChange::Updated,
            None => ReminderChange::TitleOrPause,
        })
    }

    /// New reminder with no delivery history.
    ///
    /// # Errors
    /// Rejects an invalid title, instruction, interval or timing rule.
    pub fn new(
        id: DomainRequestId,
        title: Option<String>,
        text: String,
        rule: ScheduleRule,
        now_ms: u64,
        new_session_interval_secs: Option<u32>,
    ) -> Result<Self, String> {
        prompt(&text)?;
        validate_interval(new_session_interval_secs)?;
        let title = title.map(valid_title).transpose()?;
        let (due_ms, recurrence) = rule.resolve(now_ms)?;
        Ok(Self {
            id,
            title,
            prompt: text,
            anchor_ms: due_ms,
            due_ms,
            recurrence,
            active: true,
            consumed: false,
            last_delivery: None,
            new_session_interval_secs,
        })
    }
    /// Display text for navigation and automation confirmation.
    pub fn label(&self) -> &str {
        self.title
            .as_deref()
            .unwrap_or_else(|| self.prompt.trim().lines().next().unwrap_or_default())
    }

    /// Earliest admission allowed by the previous delivery.
    fn delivery_floor_ms(&self) -> Option<u64> {
        self.last_delivery.as_ref().map(|last| last.available_ms)
    }
    fn eligible_at(&self) -> u64 {
        self.due_ms.max(self.delivery_floor_ms().unwrap_or(0))
    }
}
/// The most recent exact accepted automatic input.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct ScheduleReservation {
    /// Reminder selected at this admission.
    pub reminder_id: DomainRequestId,
    /// Exact allocation and rendered input, including the original prompt after edits or deletion.
    pub input: ContinuationInput,
    /// Latest anchored occurrence represented by a coalesced round.
    pub occurrence_ms: u64,
    /// True after a linked discard, terminal Turn or confirmed fresh delivery.
    pub settled: bool,
}
/// A pending cross-Session delivery. The existing reservation owns automatic inputs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct DeliveryAttempt {
    /// Reserved once, before creating the target.
    pub target_session_id: SessionId,
    /// An explicit run uses the frozen reminder and command identity without a round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual: Option<ManualAttempt>,
}

/// Manual delivery key retained until the destination accepts the message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct ManualAttempt {
    /// Retained reminder, immutable while pending.
    pub reminder_id: DomainRequestId,
    /// Source command message identity.
    pub message_id: MessageId,
    /// Time the operator requested delivery.
    pub occurrence_ms: u64,
}

/// Input for the destination. Its receipt remains in the source domain.
#[derive(Debug)]
pub struct PendingDelivery {
    /// Original target, never replaced on recovery.
    pub target_session_id: SessionId,
    /// Exact input identity.
    pub message_id: MessageId,
    /// Immutable scheduled message.
    pub text: String,
}

/// One bounded Session-wide allowance, never reset by reminder replacement.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct ScheduleState {
    /// At most 16 current reminders.
    pub reminders: Vec<Reminder>,
    /// Lifetime accepted automatic parent Turns, at most 100.
    pub allocated_rounds: u64,
    /// Latest acceptance only; history remains in canonical controls.
    pub reservation: Option<ScheduleReservation>,
    /// Pending until acknowledged by the destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_delivery: Option<DeliveryAttempt>,
    /// Earlier receipts, oldest first. The most recent receipt lives on the rule.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    history: BTreeMap<DomainRequestId, Vec<ReminderDelivery>>,
}
/// Validates a bounded set of reminders returned by a Store or remote catalog.
///
/// # Errors
/// Rejects duplicate IDs, invalid prompts and invalid recurrence arithmetic.
pub fn validate_reminders<'a>(
    reminders: impl ExactSizeIterator<Item = &'a Reminder>,
) -> Result<(), String> {
    if reminders.len() > MAXIMUM_REMINDERS {
        return Err("invalid Schedule capacity".into());
    }
    let mut ids = [None; MAXIMUM_REMINDERS];
    for (index, reminder) in reminders.enumerate() {
        prompt(&reminder.prompt)?;
        if let Some(title) = &reminder.title {
            validate_title(title)?;
        }
        if matches!(
            reminder.recurrence,
            Recurrence::Monthly { .. } | Recurrence::Weekly { .. }
        ) {
            reminder.recurrence.wall_clock()?;
        }
        validate_interval(reminder.new_session_interval_secs)?;
        if !valid_deadline(reminder.due_ms) {
            return Err(format!(
                "Schedule reminder {} exceeds the supported calendar. Restore a deadline at or before {}.",
                reminder.id,
                jiff::Timestamp::MAX
            ));
        }
        let id = Some(&reminder.id);
        if ids[..index].contains(&id)
            || reminder.anchor_ms == 0
            || reminder.due_ms < reminder.anchor_ms
            || match &reminder.recurrence {
                Recurrence::Once => reminder.due_ms != reminder.anchor_ms,
                Recurrence::Every { interval_ms } => {
                    *interval_ms < MIN_INTERVAL_MS
                        || *interval_ms > reminder.anchor_ms
                        || !(reminder.due_ms - reminder.anchor_ms).is_multiple_of(*interval_ms)
                }
                _ => false,
            }
            || (reminder.consumed && reminder.active)
            || reminder
                .last_delivery
                .as_ref()
                .is_some_and(|last| !valid_delivery(last))
        {
            return Err("invalid reminder identity or anchored time".into());
        }
        ids[index] = id;
    }
    Ok(())
}
fn validate_interval(interval: Option<u32>) -> Result<(), String> {
    if interval.is_some_and(|seconds| !(60..=604_800).contains(&seconds)) {
        return Err("New Session interval must be 60 to 604800 seconds".into());
    }
    Ok(())
}

/// Validates the confirmation fields carried by the history read.
pub fn valid_delivery(delivery: &ReminderDelivery) -> bool {
    delivery.occurrence_ms > 0
        && delivery.delivered_ms > 0
        && delivery.available_ms > MIN_INTERVAL_MS
        && delivery
            .lifetime_round
            .is_none_or(|round| (1..=100).contains(&round))
}

fn target_id(source: &SessionId, message: &MessageId) -> SessionId {
    use sha2::{Digest, Sha256};
    // Both components can occupy the whole ID limit. Hash the delimited pair once.
    rsi_counters::observe!(Hashing);
    let mut hash = Sha256::new();
    hash.update(source.as_str());
    hash.update([0]);
    hash.update(message.as_str());
    SessionId::new(format!("schedule-{:x}", hash.finalize())).expect("bounded session identity")
}

fn record_delivery(
    history: &mut BTreeMap<DomainRequestId, Vec<ReminderDelivery>>,
    reminder: &mut Reminder,
    receipt: ReminderDelivery,
) {
    if let Some(previous) = reminder.last_delivery.replace(receipt) {
        let older = history.entry(reminder.id.clone()).or_default();
        if older.len() == DELIVERY_HISTORY_LIMIT - 1 {
            older.remove(0);
        }
        older.push(previous);
    }
}

impl ScheduleState {
    pub(crate) fn summary(mut self) -> Self {
        self.history.clear();
        self
    }

    /// Whether the Session has spent its lifetime automatic Turn allowance.
    pub const fn exhausted(&self) -> bool {
        self.allocated_rounds >= 100
    }

    /// Reads a committed snapshot with the Schedule codec.
    ///
    /// # Errors
    /// Rejects a different domain, an unsupported codec and malformed state.
    pub fn from_snapshot(
        snapshot: &rsi_agent_session_protocol::DomainSnapshot,
    ) -> Result<Self, String> {
        if snapshot.identity().id() != crate::SCHEDULE_DOMAIN
            || snapshot.identity().version() != crate::SCHEDULE_CODEC_VERSION
        {
            return Err("unsupported Schedule domain or codec".into());
        }
        let state =
            Self::deserialize(snapshot.state().value()).map_err(|error| error.to_string())?;
        state.validate()?;
        Ok(state)
    }
    /// Validates external/durable state at the owning boundary.
    ///
    /// # Errors
    /// Malformed capacity, timer arithmetic, identity or frozen input is rejected.
    pub fn validate(&self) -> Result<(), String> {
        if self.allocated_rounds > 100 || (self.allocated_rounds == 0) != self.reservation.is_none()
        {
            return Err("invalid Schedule capacity or allocation state".into());
        }
        validate_reminders(self.reminders.iter())?;
        if let Some(reservation) = &self.reservation {
            let input = &reservation.input;
            if input.owner.as_str() != OWNER
                || input.round != self.allocated_rounds
                || input.message_id != message_id(self.allocated_rounds)?
                || reservation.occurrence_ms == 0
            {
                return Err("invalid frozen Schedule reservation".into());
            }
            let header = input_header(
                &reservation.reminder_id,
                reservation.occurrence_ms,
                input.round,
            );
            let body = input
                .text
                .strip_prefix(&header)
                .and_then(|text| text.strip_suffix(INPUT_END))
                .ok_or("invalid frozen Schedule input")?;
            prompt(body)?;
        }
        for (id, older) in &self.history {
            if older.is_empty()
                || older.len() >= DELIVERY_HISTORY_LIMIT
                || !self
                    .reminders
                    .iter()
                    .any(|r| &r.id == id && r.last_delivery.is_some())
                || !older.iter().all(valid_delivery)
            {
                return Err("invalid Schedule delivery history".into());
            }
        }
        if let Some(attempt) = &self.pending_delivery {
            let id = match &attempt.manual {
                Some(run) if run.occurrence_ms > 0 && self.open_reservation().is_none() => {
                    &run.reminder_id
                }
                None => {
                    &self
                        .open_reservation()
                        .ok_or("missing dispatched reservation")?
                        .reminder_id
                }
                Some(_) => return Err("invalid pending Schedule delivery".into()),
            };
            if !self
                .reminders
                .iter()
                .any(|r| &r.id == id && r.new_session_interval_secs.is_some())
            {
                return Err("missing fresh-Session reminder".into());
            }
        }
        Ok(())
    }
    /// Adds new intent without spending or replenishing its Session allowance.
    ///
    /// # Errors
    /// Rejects exhausted capacity, duplicate identities, invalid prompts or timer overflow.
    pub fn create(
        &mut self,
        id: DomainRequestId,
        title: Option<String>,
        text: String,
        rule: ScheduleRule,
        now_ms: u64,
        new_session_interval_secs: Option<u32>,
    ) -> Result<(), String> {
        if self.exhausted()
            || self.reminders.len() >= MAXIMUM_REMINDERS
            || self.reminders.iter().any(|r| r.id == id)
        {
            return Err("Schedule allowance, reminder capacity or identity is unavailable".into());
        }
        self.reminders.push(Reminder::new(
            id,
            title,
            text,
            rule,
            now_ms,
            new_session_interval_secs,
        )?);
        Ok(())
    }
    /// Applies the operator's patch to precisely the observed reminder. Already
    /// admitted input and the delivery floor are independent of the next cadence.
    ///
    /// # Errors
    /// Rejects stale or ended reminders, invalid intent and depleted allowance.
    pub fn edit(
        &mut self,
        expected: &Reminder,
        patch: ReminderEdit,
        now_ms: u64,
    ) -> Result<(), String> {
        self.require_editable(&expected.id)?;
        if self.exhausted() && patch.active.unwrap_or(expected.active) {
            return Err("The reminder has ended or its Session allowance is spent".into());
        }
        let current = self
            .reminders
            .iter_mut()
            .find(|r| *r == expected)
            .ok_or("The reminder changed. Review the current reminder before saving")?;
        match current.apply(patch, now_ms)? {
            ReminderChange::Unchanged => Err("No reminder changes".into()),
            _ => Ok(()),
        }
    }
    /// Selects exactly the retained reminders to resume; no budget reset.
    ///
    /// # Errors
    /// Rejects empty, duplicate or unknown selections; consumed or exhausted
    /// selections are accepted only to clean up their unsettled reservation.
    pub fn resume(&mut self, ids: &[DomainRequestId]) -> Result<(), String> {
        if self.pending_delivery.is_some() {
            return Err("A scheduled delivery is pending".into());
        }
        let available = !self.exhausted();
        let cleanup = self.reservation.as_ref().filter(|r| !r.settled);
        if ids.is_empty()
            || ids.len() > MAXIMUM_REMINDERS
            || ids.iter().enumerate().any(|(index, id)| {
                let pending = cleanup.is_some_and(|r| &r.reminder_id == id);
                ids[..index].contains(id)
                    || !pending
                        && !self
                            .reminders
                            .iter()
                            .any(|r| &r.id == id && !r.consumed && available)
            })
        {
            return Err(
                "resume requires pending reminders with allowance or an unsettled reservation"
                    .into(),
            );
        }
        for reminder in &mut self.reminders {
            reminder.active = ids.contains(&reminder.id) && !reminder.consumed && available;
        }
        Ok(())
    }
    /// Deletes one reminder without refunding its accepted work.
    ///
    /// # Errors
    /// Rejects an unknown reminder identity.
    pub fn delete(&mut self, id: &DomainRequestId) -> Result<Reminder, String> {
        self.require_editable(id)?;
        let index = self
            .reminders
            .iter()
            .position(|r| &r.id == id)
            .ok_or("reminder not found")?;
        self.history.remove(id);
        Ok(self.reminders.remove(index))
    }
    /// Confirmed deliveries from newest to oldest for a retained reminder.
    pub fn into_deliveries(mut self, id: &DomainRequestId) -> Option<Vec<ReminderDelivery>> {
        let reminder = self.reminders.into_iter().find(|r| &r.id == id)?;
        let mut deliveries = self.history.remove(id).unwrap_or_default();
        deliveries.extend(reminder.last_delivery);
        deliveries.reverse();
        Some(deliveries)
    }

    fn open_reservation(&self) -> Option<&ScheduleReservation> {
        self.reservation.as_ref().filter(|r| !r.settled)
    }

    /// The reminder whose delivery is still outstanding.
    pub fn pending_id(&self) -> Option<&DomainRequestId> {
        self.pending_delivery
            .as_ref()
            .and_then(|attempt| attempt.manual.as_ref())
            .map(|run| &run.reminder_id)
            .or_else(|| self.open_reservation().map(|r| &r.reminder_id))
    }

    fn require_editable(&self, id: &DomainRequestId) -> Result<(), String> {
        if self.pending_delivery.is_some() && self.pending_id() == Some(id) {
            return Err("The scheduled delivery is pending".into());
        }
        Ok(())
    }

    /// Stages an operator follow-up without changing the retained rule or automatic budget.
    /// The owner checks target availability and any outstanding execution before publication.
    ///
    /// # Errors
    /// Rejects an unknown task or a delivery inside its minimum interval.
    pub fn run_now(
        &mut self,
        id: &DomainRequestId,
        message_id: MessageId,
        now_ms: u64,
        source: &SessionId,
    ) -> Result<(Option<String>, Option<MessageId>), String> {
        let (same, busy) = match self.pending_id() {
            Some(pending) => (pending == id, true),
            None => (false, false),
        };
        let reminder = self
            .reminders
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or("reminder not found")?;
        let fresh = reminder.new_session_interval_secs.is_some();
        if same || fresh && busy {
            return Err("reminder execution is still active".into());
        }
        if now_ms == 0
            || reminder
                .delivery_floor_ms()
                .is_some_and(|floor| now_ms < floor)
        {
            return Err("reminder delivery interval is still active".into());
        }
        let previous = reminder
            .last_delivery
            .as_ref()
            .filter(|last| last.target_session_id.is_none())
            .map(|last| last.message_id.clone());
        if fresh {
            self.pending_delivery = Some(DeliveryAttempt {
                target_session_id: target_id(source, &message_id),
                manual: Some(ManualAttempt {
                    reminder_id: id.clone(),
                    message_id,
                    occurrence_ms: now_ms,
                }),
            });
            return Ok((None, previous));
        }
        let text = manual_input(reminder, now_ms);
        record_delivery(
            &mut self.history,
            reminder,
            ReminderDelivery {
                message_id,
                occurrence_ms: now_ms,
                delivered_ms: now_ms,
                available_ms: now_ms.saturating_add(MIN_INTERVAL_MS),
                lifetime_round: None,
                target_session_id: None,
            },
        );
        Ok((Some(text), previous))
    }

    /// Earliest eligible due time, absent while the previous accepted round is open.
    pub fn next_due(&self) -> Option<u64> {
        self.next_scheduled().map(|(_, rule)| rule.eligible_at())
    }
    /// The Session's next eligible deadline, without the saved instruction.
    pub fn next_mark(&self) -> Option<crate::ScheduleMark> {
        let (_, rule) = self.next_scheduled()?;
        Some(crate::ScheduleMark {
            id: rule.id.clone(),
            title: rule.title.clone(),
            due_ms: rule.eligible_at(),
            workspace: false,
        })
    }
    fn next_scheduled(&self) -> Option<(usize, &Reminder)> {
        if self.exhausted() || self.pending_id().is_some() {
            return None;
        }
        self.reminders
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.active)
            .min_by_key(|(_, rule)| (rule.eligible_at(), rule.due_ms, &rule.id))
    }
    /// Preview a local input. A fresh delivery renders its input once inside the dispatch command.
    ///
    /// # Errors
    /// Rejects an unsettled round or absent due work.
    pub fn due_input(&self, now_ms: u64) -> Result<Option<ContinuationInput>, String> {
        let (_, reminder) = self.due_reminder(now_ms).ok_or("no due Schedule round")?;
        if reminder.new_session_interval_secs.is_some() {
            return Ok(None);
        }
        self.input(reminder, now_ms).map(|(_, input)| Some(input))
    }

    fn due_reminder(&self, now_ms: u64) -> Option<(usize, &Reminder)> {
        self.next_scheduled()
            .filter(|(_, rule)| rule.eligible_at() <= now_ms)
    }

    fn input(&self, reminder: &Reminder, now_ms: u64) -> Result<(u64, ContinuationInput), String> {
        let occurrence_ms = reminder.recurrence.latest_due(reminder.due_ms, now_ms)?;
        let round = self.allocated_rounds + 1;
        let input = ContinuationInput {
            owner: owner(),
            round,
            message_id: message_id(round)?,
            text: render_input(&reminder.id, &reminder.prompt, occurrence_ms, round),
        };
        Ok((occurrence_ms, input))
    }
    /// Proposes one due input for atomic idle admission. Failure preserves state.
    ///
    /// # Errors
    /// Rejects an unsettled round, absent due work or overflowing anchored arithmetic.
    pub fn reserve(&mut self, now_ms: u64) -> Result<&ContinuationInput, String> {
        self.admit(now_ms, None)
    }

    /// Commits a fresh destination identity and advances the cadence without local input.
    ///
    /// # Errors
    /// Rejects a linked reminder, unavailable admission or overflowing deadline.
    pub fn dispatch(
        &mut self,
        source: &SessionId,
        now_ms: u64,
    ) -> Result<&ContinuationInput, String> {
        self.admit(now_ms, Some(source))
    }

    fn admit(
        &mut self,
        now_ms: u64,
        source: Option<&SessionId>,
    ) -> Result<&ContinuationInput, String> {
        let (index, reminder) = self.due_reminder(now_ms).ok_or("no due Schedule round")?;
        if reminder.new_session_interval_secs.is_some() != source.is_some() {
            return Err("Schedule destination changed".into());
        }
        let (occurrence_ms, input) = self.input(reminder, now_ms)?;
        let reminder = &mut self.reminders[index];
        let next = reminder.recurrence.next(occurrence_ms, now_ms)?;
        if let Some(source) = source {
            self.pending_delivery = Some(DeliveryAttempt {
                target_session_id: target_id(source, &input.message_id),
                manual: None,
            });
        } else {
            record_delivery(
                &mut self.history,
                reminder,
                ReminderDelivery {
                    message_id: input.message_id.clone(),
                    occurrence_ms,
                    delivered_ms: now_ms,
                    lifetime_round: Some(input.round),
                    target_session_id: None,
                    available_ms: if next.is_some() {
                        occurrence_ms
                    } else {
                        now_ms
                    }
                    .saturating_add(MIN_INTERVAL_MS),
                },
            );
        }
        if let Some(next) = next {
            reminder.due_ms = next;
        } else {
            reminder.active = false;
            reminder.consumed = true;
        }
        self.allocated_rounds = input.round;
        let reservation = self.reservation.insert(ScheduleReservation {
            reminder_id: reminder.id.clone(),
            input,
            occurrence_ms,
            settled: false,
        });
        Ok(&reservation.input)
    }
    /// Consume a validated snapshot to deliver its original attempt, without copying the input.
    pub fn into_pending(self) -> Option<PendingDelivery> {
        let attempt = self.pending_delivery?;
        let (message_id, text) = if let Some(manual) = attempt.manual {
            let reminder = self.reminders.iter().find(|r| r.id == manual.reminder_id)?;
            (
                manual.message_id,
                manual_input(reminder, manual.occurrence_ms),
            )
        } else {
            let input = self.reservation?.input;
            (input.message_id, input.text)
        };
        Some(PendingDelivery {
            target_session_id: attempt.target_session_id,
            message_id,
            text,
        })
    }

    /// Confirm only a matching cross-Session acceptance. Retries use the command receipt.
    ///
    /// # Errors
    /// Rejects a different destination, absent attempt or invalid timestamp.
    pub fn confirm(&mut self, message: &MessageId, delivered_ms: u64) -> Result<(), String> {
        let attempt = self
            .pending_delivery
            .as_ref()
            .ok_or("no pending Schedule delivery")?;
        let (id, occurrence_ms, round) = match &attempt.manual {
            Some(manual) if &manual.message_id == message => {
                (&manual.reminder_id, manual.occurrence_ms, None)
            }
            None => {
                let reserved = self
                    .reservation
                    .as_ref()
                    .filter(|r| !r.settled && &r.input.message_id == message)
                    .ok_or("Schedule reservation changed")?;
                (
                    &reserved.reminder_id,
                    reserved.occurrence_ms,
                    Some(reserved.input.round),
                )
            }
            Some(_) => return Err("Schedule command identity changed".into()),
        };
        let reminder = self
            .reminders
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or("missing pending reminder")?;
        let seconds = reminder
            .new_session_interval_secs
            .ok_or("Schedule destination changed")?;
        if delivered_ms == 0 {
            return Err("Invalid Schedule delivery time".into());
        }
        record_delivery(
            &mut self.history,
            reminder,
            ReminderDelivery {
                message_id: message.clone(),
                occurrence_ms,
                delivered_ms,
                lifetime_round: round,
                available_ms: delivered_ms.saturating_add(1000 * u64::from(seconds)),
                target_session_id: Some(attempt.target_session_id.clone()),
            },
        );
        if let Some(reservation) = self.reservation.as_mut() {
            reservation.settled = true;
        }
        self.pending_delivery = None;
        Ok(())
    }

    /// Delete a bounded selection of observed completed reminders atomically.
    ///
    /// # Errors
    /// Rejects any duplicate, missing, paused, active or pending reminder.
    pub fn delete_inactive(&mut self, ids: &[DomainRequestId]) -> Result<(), String> {
        if ids.is_empty()
            || ids.len() > MAXIMUM_REMINDERS
            || ids.iter().enumerate().any(|(index, id)| {
                ids[..index].contains(id)
                    || self.pending_id() == Some(id)
                    || !self.reminders.iter().any(|r| &r.id == id && r.consumed)
            })
        {
            return Err("Choose completed reminders without pending deliveries".into());
        }
        self.reminders.retain(|r| !ids.contains(&r.id));
        for id in ids {
            self.history.remove(id);
        }
        Ok(())
    }

    /// Settles only the exact allocated input; accepted rounds are never refunded.
    ///
    /// # Errors
    /// Rejects a message that is not the current reservation.
    pub fn settle(&mut self, message: &MessageId) -> Result<(), String> {
        if self.pending_delivery.is_some() {
            return Err("Schedule destination acknowledgement required".into());
        }
        let reservation = self
            .reservation
            .as_mut()
            .filter(|r| &r.input.message_id == message)
            .ok_or("Schedule reservation changed")?;
        reservation.settled = true;
        Ok(())
    }
}
/// Render application delivery using the stored instruction and occurrence.
pub fn manual_input(reminder: &Reminder, now_ms: u64) -> String {
    format!(
        "[SCHEDULE REMINDER]\nThis is a scheduled message from the user\nschedule_id_json: {}\noccurrence_at_unix_ms: {now_ms}\nreminder_prompt_json: {}",
        serde_json::json!(reminder.id),
        serde_json::json!(reminder.prompt),
    )
}

/// Stable logical owner for one Session's Schedule domain.
///
/// # Panics
/// Only if the protocol stops accepting the constant `schedule` identity.
pub fn owner() -> DomainRequestId {
    DomainRequestId::new(OWNER).expect("constant identity")
}
/// Stable internal request identity for an allocated round.
///
/// # Errors
/// Rejects an operation whose encoded identity exceeds the protocol bounds.
pub fn request_id(round: u64, operation: &str) -> Result<DomainRequestId, String> {
    DomainRequestId::new(format!("schedule-{operation}-{round}")).map_err(|e| e.to_string())
}
fn message_id(round: u64) -> Result<MessageId, String> {
    MessageId::new(format!("schedule-round-{round}")).map_err(|e| e.to_string())
}
fn validate_title(text: &str) -> Result<(), String> {
    if text.is_empty()
        || text.trim() != text
        || text.chars().count() > 120
        || text.chars().any(char::is_control)
    {
        return Err("Use a title of 1 to 120 characters".into());
    }
    Ok(())
}
/// Trim a new display title and enforce the shared title boundary.
///
/// # Errors
/// Rejects empty, oversized or multiline titles.
pub fn valid_title(text: String) -> Result<String, String> {
    let trimmed = text.trim();
    validate_title(trimmed)?;
    Ok(if trimmed.len() == text.len() {
        text
    } else {
        trimmed.to_owned()
    })
}
/// Validate a user-authored instruction at a create or edit boundary.
///
/// # Errors
/// Rejects empty, oversized or unsafe instructions.
pub fn prompt(text: &str) -> Result<(), String> {
    if text.len() > 2048
        || text.trim().is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(
            "reminder prompt must contain 1..=2048 UTF-8 bytes without control characters".into(),
        );
    }
    Ok(())
}

const INPUT_END: &str = "\nThis finite round cannot create or replenish reminders.";

fn input_header(id: &DomainRequestId, occurrence_ms: u64, round: u64) -> String {
    format!(
        "Scheduled reminder {id} at UTC Unix ms {occurrence_ms}. Automatic parent round {round}/100.\n"
    )
}

fn render_input(id: &DomainRequestId, prompt: &str, occurrence_ms: u64, round: u64) -> String {
    let mut text = input_header(id, occurrence_ms, round);
    text.reserve_exact(prompt.len() + INPUT_END.len());
    text.push_str(prompt);
    text.push_str(INPUT_END);
    text
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_schedule,
    ScheduleState,
    crate::SCHEDULE_CODEC_VERSION,
    format!(
        "tests/fixtures/persistence/schedule-v{}.json",
        crate::SCHEDULE_CODEC_VERSION
    ),
    {
        let mut state = ScheduleState::default();
        let mut samples = vec![state.clone()];
        state
            .create(
                DomainRequestId::new("fixture").unwrap(),
                Some("Compile".into()),
                "Check 中🦀".into(),
                ScheduleRule::Every {
                    interval_ms: 300_000,
                },
                1000,
                None,
            )
            .unwrap();
        samples.push(state.clone());
        state.reserve(301_000).unwrap();
        samples.push(state.clone());
        let message = state.reservation.as_ref().unwrap().input.message_id.clone();
        state.settle(&message).unwrap();
        state
            .run_now(
                &DomainRequestId::new("fixture").unwrap(),
                MessageId::new("manual").unwrap(),
                361_000,
                &SessionId::new("source").unwrap(),
            )
            .unwrap();
        samples.push(state.clone());
        state
            .create(
                DomainRequestId::new("calendar").unwrap(),
                None,
                "Review the weekly changes".into(),
                serde_json::from_value(serde_json::json!({
                    "kind":"cron", "expression":"30 9 * * 1-5", "time_zone":"America/New_York"
                }))
                .unwrap(),
                361_000,
                None,
            )
            .unwrap();
        samples.push(state.clone());
        let source = SessionId::new("source").unwrap();
        let task = state.reminders[0].clone();
        state
            .edit(
                &task,
                ReminderEdit {
                    new_session_interval_secs: Some(90),
                    ..Default::default()
                },
                400_000,
            )
            .unwrap();
        let accepted = state.dispatch(&source, 601_000).unwrap().message_id.clone();
        samples.push(state.clone());
        state.confirm(&accepted, 601_001).unwrap();
        samples.push(state.clone());
        let manual = MessageId::new("manual-fresh").unwrap();
        state
            .run_now(&task.id, manual.clone(), 700_000, &source)
            .unwrap();
        samples.push(state.clone());
        state.confirm(&manual, 701_000).unwrap();
        for (id, rule) in [
            (
                "weekly",
                serde_json::json!({"kind":"weekly","weekdays_mask":62,"time":"17:15","time_zone":"UTC"}),
            ),
            (
                "monthly",
                serde_json::json!({"kind":"monthly","day":31,"time":"09:15","time_zone":"Asia/Shanghai"}),
            ),
            (
                "rrule",
                serde_json::json!({"kind":"rrule","rrule":"DTSTART:20261228T153000Z\nRRULE:FREQ=MONTHLY;BYDAY=-1FR"}),
            ),
        ] {
            state
                .create(
                    DomainRequestId::new(id).unwrap(),
                    Some(id.into()),
                    "Review status".into(),
                    serde_json::from_value(rule).unwrap(),
                    701_000,
                    None,
                )
                .unwrap();
        }
        samples.push(state);

        let samples: Vec<ScheduleState> = samples;
        for sample in &samples {
            sample.validate().unwrap();
        }
        samples
    },
    |path, version| {
        use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
        let fixture: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for sample in fixture["payload"]["samples"].as_array().unwrap() {
            let value = serde_json::from_str(sample.as_str().unwrap()).unwrap();
            let snapshot = DomainSnapshot::new(
                DomainIdentity::new(crate::SCHEDULE_DOMAIN, version).unwrap(),
                DomainStateValue::new(value).unwrap(),
            );
            assert_eq!(
                ScheduleState::from_snapshot(&snapshot).unwrap_err(),
                "unsupported Schedule domain or codec"
            );
        }
    }
);
