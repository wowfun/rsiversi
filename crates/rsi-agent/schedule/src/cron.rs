//! Five-field wall-clock schedules resolved against the IANA time-zone database.
use jiff::{
    Timestamp,
    civil::Date,
    tz::{AmbiguousOffset, TimeZone},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Hash, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
struct CronSpec {
    expression: String,
    time_zone: String,
}

/// Calendar recurrence. Only its five-field expression and IANA zone are durable.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "CronSpec")]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct CronSchedule {
    #[serde(flatten)]
    spec: CronSpec,
    #[serde(skip)]
    pub(super) calendar: Calendar,
}

impl std::hash::Hash for CronSchedule {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.spec.hash(state);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Calendar {
    zone: TimeZone,
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    intersect_days: bool,
}

fn number(text: &str) -> Result<u64, String> {
    if !text.bytes().all(|c| c.is_ascii_digit()) {
        return Err(format!("invalid cron number {text:?}"));
    }
    text.parse()
        .map_err(|_| format!("invalid cron number {text:?}"))
}

fn field(text: &str, min: u8, max: u8) -> Result<u64, String> {
    let mut bits = 0;
    for item in text.split(',') {
        let (range, step) = item
            .split_once('/')
            .map_or((item, None), |(r, s)| (r, Some(s)));
        let (lo, hi) = if range == "*" {
            (u64::from(min), u64::from(max))
        } else if let Some((lo, hi)) = range.split_once('-') {
            (number(lo)?, number(hi)?)
        } else if step.is_none() {
            let value = number(range)?;
            (value, value)
        } else {
            return Err(format!(
                "cron step requires a range or wildcard in {item:?}"
            ));
        };
        let stride = step.map(number).transpose()?.unwrap_or(1);
        if lo < u64::from(min) || hi > u64::from(max) || lo > hi || stride == 0 {
            return Err(format!("invalid cron field {item:?} for {min}..={max}"));
        }
        // A stride longer than this field selects only its first value.
        for value in (lo..=hi).step_by(stride.min(64) as usize) {
            bits |= 1 << value;
        }
    }
    Ok(bits)
}

impl TryFrom<CronSpec> for CronSchedule {
    type Error = String;
    fn try_from(spec: CronSpec) -> Result<Self, String> {
        if spec.expression.len() > 512 || spec.time_zone.len() > 255 {
            return Err("cron expression exceeds 512 bytes or IANA zone exceeds 255 bytes".into());
        }
        let mut fields = spec.expression.split_whitespace();
        let mut next = || fields.next().ok_or("cron requires five numeric fields");
        let minutes = field(next()?, 0, 59)?;
        let hours = field(next()?, 0, 23)?;
        let days = next()?;
        let months = field(next()?, 1, 12)?;
        let weekdays = next()?;
        if fields.next().is_some() || spec.expression.trim() != spec.expression {
            return Err("cron requires exactly five trimmed numeric fields".into());
        }
        let weekday_bits = field(weekdays, 0, 7)?;
        let calendar = Calendar {
            zone: time_zone(&spec.time_zone)?,
            minutes,
            hours,
            days: field(days, 1, 31)?,
            months,
            weekdays: weekday_bits & 127 | (weekday_bits >> 7),
            intersect_days: days.starts_with('*') || weekdays.starts_with('*'),
        };
        Ok(Self { spec, calendar })
    }
}

pub(super) fn time_zone(id: &str) -> Result<TimeZone, String> {
    if id.len() > 255 || (id != "UTC" && !id.contains('/')) {
        return Err("Use UTC or an IANA Area/Location".into());
    }
    let zone = TimeZone::get(id).map_err(|e| e.to_string())?;
    if zone.is_unknown() {
        return Err("Choose a known IANA time zone".into());
    }
    Ok(zone)
}

fn values(mut bits: u64, forward: bool) -> impl Iterator<Item = i8> {
    std::iter::from_fn(move || {
        if bits == 0 {
            return None;
        }
        let value = if forward {
            bits.trailing_zeros()
        } else {
            bits.ilog2()
        };
        bits &= !(1 << value);
        Some(i8::try_from(value).expect("a u64 bit index is at most 63"))
    })
}

fn from_edge(bits: u64, edge: i8, forward: bool) -> u64 {
    bits & if forward {
        u64::MAX << edge
    } else {
        (2u64 << edge) - 1
    }
}

impl Calendar {
    fn matches_day(&self, date: Date) -> bool {
        let dom = self.days & (1 << date.day()) != 0;
        let dow = self.weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        if self.intersect_days {
            dom && dow
        } else {
            dom || dow
        }
    }
}

impl Calendar {
    pub(super) fn wall_clock(
        time: &str,
        zone: &str,
        day: Option<u8>,
        weekdays_mask: u8,
    ) -> Result<Self, String> {
        let Some((hour, minute)) = time.split_once(':') else {
            return Err("Use HH:MM".into());
        };
        if hour.len() != 2
            || minute.len() != 2
            || !hour
                .bytes()
                .chain(minute.bytes())
                .all(|c| c.is_ascii_digit())
            || weekdays_mask == 0
            || weekdays_mask > 127
        {
            return Err("Choose a local time and one or more weekdays".into());
        }
        let minute = number(minute)?;
        let hour = number(hour)?;
        if minute > 59 || hour > 23 || day.is_some_and(|day| !(1..=31).contains(&day)) {
            return Err("Use a clock from 00:00 through 23:59 and day 1 through 31".into());
        }
        Ok(Self {
            zone: time_zone(zone)?,
            minutes: 1 << minute,
            hours: 1 << hour,
            days: day.map_or(u64::MAX, |day| 1 << day),
            months: u64::MAX,
            weekdays: u64::from((weekdays_mask << 1) | (weekdays_mask >> 6)),
            intersect_days: true,
        })
    }

    fn instant(&self, date: Date, hour: i8, minute: i8) -> Option<u64> {
        let candidate = self
            .zone
            .to_ambiguous_timestamp(date.at(hour, minute, 0, 0));
        if matches!(candidate.offset(), AmbiguousOffset::Gap { .. }) {
            return None;
        }
        candidate.earlier().ok()?.as_millisecond().try_into().ok()
    }

    fn find(&self, boundary: u64, future: bool) -> Option<u64> {
        let stamp = Timestamp::from_millisecond(boundary.try_into().ok()?).ok()?;
        let local = self.zone.to_datetime(stamp);
        // On the second pass through a fold, an already elapsed minute can
        // have a later civil time, even on the following local date.
        let cutoff = if !future
            && let AmbiguousOffset::Fold { before, after } =
                self.zone.to_ambiguous_timestamp(local).offset()
            && self.zone.to_offset(stamp) == after
        {
            before.to_datetime(stamp)
        } else {
            local
        };
        let mut date = cutoff.date();
        let start_year = date.year();
        // The Gregorian weekday and leap-year pattern repeats every 400 years.
        while date.year().abs_diff(start_year) <= 400 {
            if self.months & (1 << date.month()) == 0 {
                date = if future {
                    date.last_of_month().tomorrow()
                } else {
                    date.first_of_month().yesterday()
                }
                .ok()?;
                continue;
            }
            if self.matches_day(date) {
                let first_date = date == cutoff.date();
                let hours = if first_date {
                    from_edge(self.hours, cutoff.hour(), future)
                } else {
                    self.hours
                };
                for h in values(hours, future) {
                    let minutes = if first_date && h == cutoff.hour() {
                        from_edge(self.minutes, cutoff.minute(), future)
                    } else {
                        self.minutes
                    };
                    for m in values(minutes, future) {
                        if let Some(t) = self
                            .instant(date, h, m)
                            .filter(|t| (*t > boundary) == future)
                        {
                            return Some(t);
                        }
                    }
                }
            }
            date = if future {
                date.tomorrow()
            } else {
                date.yesterday()
            }
            .ok()?;
        }
        None
    }

    pub(super) fn next_after(&self, ms: u64) -> Option<u64> {
        self.find(ms, true)
    }
    pub(super) fn latest_due(&self, now: u64, floor: u64) -> u64 {
        if now == floor {
            floor
        } else {
            self.find(now, false).unwrap_or(floor).max(floor)
        }
    }
}
