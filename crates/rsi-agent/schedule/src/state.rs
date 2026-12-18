//! Validated durable data and effect-free timer arithmetic.
use rsi_agent_session_protocol::{ContinuationInput, DomainRequestId, MessageId};
use serde::{Deserialize, Serialize};

pub(crate) const MIN_INTERVAL_MS: u64 = 60_000;
const MAXIMUM_REMINDERS: usize = 16;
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
    /// Fixed-rate occurrences anchored at creation.
    Every {
        /// Interval, at least one minute.
        interval_ms: u64,
    },
    /// Five-field recurrence in an explicit IANA time zone.
    Cron(Box<crate::CronSchedule>),
}

impl ScheduleRule {
    fn resolve(self, now_ms: u64) -> Result<(u64, Recurrence), String> {
        Ok(match self {
            ScheduleRule::After { delay_ms } if delay_ms > 0 =>
                (now_ms.checked_add(delay_ms).ok_or("Schedule time overflow")?, Recurrence::Once),
            ScheduleRule::At { at_ms } if at_ms > now_ms => (at_ms, Recurrence::Once),
            ScheduleRule::Every { interval_ms } if interval_ms >= MIN_INTERVAL_MS =>
                (now_ms.checked_add(interval_ms).ok_or("Schedule time overflow")?, Recurrence::Every { interval_ms }),
            ScheduleRule::Cron(cron) => (cron.next_after(now_ms).ok_or("cron has no future occurrence")?, Recurrence::Cron(cron)),
            _ => return Err("Schedule requires a future instant, positive delay or interval of at least one minute".into()),
        })
    }
}

/// Recurrence retained after the first UTC deadline has been resolved.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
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
}
/// Durable reminder. Active intent alone never authorizes a timer.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Reminder {
    /// Stable logical identity.
    pub id: DomainRequestId,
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
}
/// Receipt retained with the reminder rule in its atomic mailbox publication.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ReminderDelivery {
    /// Exact command or continuation message accepted in the owning Session.
    pub message_id: MessageId,
    /// Earliest UTC time when the next delivery may be admitted.
    pub available_ms: u64,
}
impl Reminder {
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
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ScheduleReservation {
    /// Reminder selected at this admission.
    pub reminder_id: DomainRequestId,
    /// Exact allocation and rendered input, including the original prompt after edits or deletion.
    pub input: ContinuationInput,
    /// Latest anchored occurrence represented by a coalesced round.
    pub occurrence_ms: u64,
    /// True only after a canonical mailbox discard or terminal Turn.
    pub settled: bool,
}
/// One bounded Session-wide allowance, never reset by reminder replacement.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ScheduleState {
    /// At most 16 current reminders.
    pub reminders: Vec<Reminder>,
    /// Lifetime accepted automatic parent Turns, at most 100.
    pub allocated_rounds: u64,
    /// Latest acceptance only; history remains in canonical controls.
    pub reservation: Option<ScheduleReservation>,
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
        let id = Some(&reminder.id);
        if ids[..index].contains(&id)
            || reminder.anchor_ms == 0
            || reminder.due_ms < reminder.anchor_ms
            || match &reminder.recurrence {
                Recurrence::Once => reminder.due_ms != reminder.anchor_ms,
                Recurrence::Every { interval_ms } => {
                    *interval_ms < MIN_INTERVAL_MS
                        || !(reminder.due_ms - reminder.anchor_ms).is_multiple_of(*interval_ms)
                        || reminder.consumed
                }
                Recurrence::Cron(_) => i64::try_from(reminder.due_ms)
                    .ok()
                    .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
                    .is_none(),
            }
            || (reminder.consumed && reminder.active)
            || reminder
                .last_delivery
                .as_ref()
                .is_some_and(|last| last.available_ms <= MIN_INTERVAL_MS)
        {
            return Err("invalid reminder identity or anchored time".into());
        }
        ids[index] = id;
    }
    Ok(())
}
impl ScheduleState {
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
        Ok(())
    }
    /// Adds new intent without spending or replenishing its Session allowance.
    ///
    /// # Errors
    /// Rejects exhausted capacity, duplicate identities, invalid prompts or timer overflow.
    pub fn create(
        &mut self,
        id: DomainRequestId,
        text: String,
        rule: ScheduleRule,
        now_ms: u64,
    ) -> Result<(), String> {
        prompt(&text)?;
        if self.exhausted()
            || self.reminders.len() >= MAXIMUM_REMINDERS
            || self.reminders.iter().any(|r| r.id == id)
        {
            return Err("Schedule allowance, reminder capacity or identity is unavailable".into());
        }
        let (due_ms, recurrence) = rule.resolve(now_ms)?;
        self.reminders.push(Reminder {
            id,
            prompt: text,
            anchor_ms: due_ms,
            due_ms,
            recurrence,
            active: true,
            consumed: false,
            last_delivery: None,
        });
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
        text: Option<String>,
        rule: Option<ScheduleRule>,
        active: Option<bool>,
        now_ms: u64,
    ) -> Result<(), String> {
        if expected.consumed || (self.exhausted() && active.unwrap_or(expected.active)) {
            return Err("The reminder has ended or its Session allowance is spent".into());
        }
        let current = self
            .reminders
            .iter_mut()
            .find(|r| *r == expected)
            .ok_or("The reminder changed. Review the current reminder before saving")?;
        if let Some(text) = &text {
            prompt(text)?;
        }
        if let Some(rule) = rule {
            let (due_ms, recurrence) = rule.resolve(now_ms)?;
            current.anchor_ms = due_ms;
            current.due_ms = due_ms;
            current.recurrence = recurrence;
        } else if text.as_ref().is_none_or(|s| s == &current.prompt)
            && active.is_none_or(|value| value == current.active)
        {
            return Err("No reminder changes".into());
        }
        if let Some(text) = text {
            current.prompt = text;
        }
        if let Some(active) = active {
            current.active = active;
        }
        Ok(())
    }
    /// Selects exactly the retained reminders to resume; no budget reset.
    ///
    /// # Errors
    /// Rejects empty, duplicate or unknown selections; consumed or exhausted
    /// selections are accepted only to clean up their unsettled reservation.
    pub fn resume(&mut self, ids: &[DomainRequestId]) -> Result<(), String> {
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
        let index = self
            .reminders
            .iter()
            .position(|r| &r.id == id)
            .ok_or("reminder not found")?;
        Ok(self.reminders.remove(index))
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
    ) -> Result<(String, Option<MessageId>), String> {
        if self
            .reservation
            .as_ref()
            .is_some_and(|r| !r.settled && &r.reminder_id == id)
        {
            return Err("reminder execution is still active".into());
        }
        let reminder = self
            .reminders
            .iter_mut()
            .find(|row| &row.id == id)
            .ok_or("reminder not found")?;
        if now_ms == 0
            || reminder
                .delivery_floor_ms()
                .is_some_and(|floor| now_ms < floor)
        {
            return Err("reminder delivery interval is still active".into());
        }
        let text = format!(
            "[SCHEDULE REMINDER]\nThis is a scheduled message from the user\nschedule_id_json: {}\noccurrence_at_unix_ms: {now_ms}\nreminder_prompt_json: {}",
            serde_json::json!(id),
            serde_json::json!(reminder.prompt),
        );
        let previous = reminder.last_delivery.replace(ReminderDelivery {
            message_id,
            available_ms: now_ms.saturating_add(MIN_INTERVAL_MS),
        });
        Ok((text, previous.map(|receipt| receipt.message_id)))
    }
    fn can_reserve(&self) -> bool {
        !self.exhausted() && self.reservation.as_ref().is_none_or(|r| r.settled)
    }
    /// Earliest eligible due time, absent while the previous accepted round is open.
    pub fn next_due(&self) -> Option<u64> {
        if !self.can_reserve() {
            return None;
        }
        self.reminders
            .iter()
            .filter(|r| r.active)
            .map(Reminder::eligible_at)
            .min()
    }
    /// Previews the input for the first due reminder without advancing its rule.
    ///
    /// # Errors
    /// Rejects an unsettled round or absent due work.
    pub fn due_input(&self, now_ms: u64) -> Result<ContinuationInput, String> {
        self.due(now_ms).map(|(_, _, input)| input)
    }
    fn due(&self, now_ms: u64) -> Result<(usize, u64, ContinuationInput), String> {
        if !self.can_reserve() {
            return Err("no due Schedule round".into());
        }
        let (index, reminder) = self
            .reminders
            .iter()
            .enumerate()
            .filter(|(_, r)| r.active && r.eligible_at() <= now_ms)
            .min_by_key(|(_, r)| (r.due_ms, &r.id))
            .ok_or("no due Schedule round")?;
        let occurrence_ms = match &reminder.recurrence {
            Recurrence::Once => reminder.due_ms,
            Recurrence::Every { interval_ms } => {
                now_ms - (now_ms - reminder.anchor_ms) % interval_ms
            }
            Recurrence::Cron(cron) => cron.latest_due(now_ms, reminder.due_ms),
        };
        let round = self.allocated_rounds + 1;
        let input = ContinuationInput {
            owner: owner(),
            round,
            message_id: message_id(round)?,
            text: render_input(&reminder.id, &reminder.prompt, occurrence_ms, round),
        };
        Ok((index, occurrence_ms, input))
    }
    /// Proposes one due input for atomic idle admission. Failure preserves state.
    ///
    /// # Errors
    /// Rejects an unsettled round, absent due work or overflowing anchored arithmetic.
    pub fn reserve(&mut self, now_ms: u64) -> Result<&ContinuationInput, String> {
        let (index, occurrence_ms, input) = self.due(now_ms)?;
        let reminder = &mut self.reminders[index];
        let next = match &reminder.recurrence {
            Recurrence::Once => None,
            Recurrence::Every { interval_ms } => Some(
                occurrence_ms
                    .checked_add(*interval_ms)
                    .ok_or("Schedule time overflow")?,
            ),
            Recurrence::Cron(cron) => cron.next_after(now_ms),
        };
        reminder.last_delivery = Some(ReminderDelivery {
            message_id: input.message_id.clone(),
            available_ms: if next.is_some() {
                occurrence_ms
            } else {
                now_ms
            }
            .saturating_add(MIN_INTERVAL_MS),
        });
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
    /// Settles only the exact allocated input; accepted rounds are never refunded.
    ///
    /// # Errors
    /// Rejects a message that is not the current reservation.
    pub fn settle(&mut self, message: &MessageId) -> Result<(), String> {
        let reservation = self
            .reservation
            .as_mut()
            .filter(|r| &r.input.message_id == message)
            .ok_or("Schedule reservation changed")?;
        reservation.settled = true;
        Ok(())
    }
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
fn prompt(text: &str) -> Result<(), String> {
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
                "Check 中🦀".into(),
                ScheduleRule::Every {
                    interval_ms: 300_000,
                },
                1000,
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
            )
            .unwrap();
        samples.push(state.clone());
        state
            .create(
                DomainRequestId::new("calendar").unwrap(),
                "Review the weekly changes".into(),
                serde_json::from_value(serde_json::json!({
                    "kind":"cron", "expression":"30 9 * * 1-5", "time_zone":"America/New_York"
                }))
                .unwrap(),
                361_000,
            )
            .unwrap();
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
