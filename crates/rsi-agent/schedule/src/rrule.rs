//! Calendar recurrence resolved in the supplied civil zone. No time-zone offset
//! or enumerated occurrence list is persisted with a rule.
use jiff::{
    Span, Timestamp,
    civil::{Date, DateTime},
    tz::{AmbiguousOffset, TimeZone},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
struct Spec {
    rrule: String,
}

/// A validated RFC 5545 DTSTART and RRULE pair.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "Spec")]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct RRule {
    #[serde(flatten)]
    spec: Spec,
    #[serde(skip)]
    plan: Plan,
}

impl std::hash::Hash for RRule {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.spec.rrule.hash(state);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Frequency {
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl Frequency {
    fn parse(value: Option<&str>) -> Result<Self, String> {
        Ok(match value {
            Some("MINUTELY") => Self::Minute,
            Some("HOURLY") => Self::Hour,
            Some("DAILY") => Self::Day,
            Some("WEEKLY") => Self::Week,
            Some("MONTHLY") => Self::Month,
            Some("YEARLY") => Self::Year,
            _ => return Err("Unsupported RRULE FREQ".into()),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Plan {
    zone: TimeZone,
    start: DateTime,
    freq: Frequency,
    interval: i64,
    count: Option<u16>,
    until: Option<i64>,
    week_start: i8,
    days: Vec<(i8, i8)>,
    month_days: Vec<i8>,
    year_days: Vec<i16>,
    weeks: Vec<i8>,
    positions: Vec<i16>,
    months: Vec<i8>,
    hours: Vec<i8>,
    minutes: Vec<i8>,
    second: i8,
}

fn local(text: &str) -> Result<DateTime, String> {
    if text.len() != 15 || !text.is_ascii() || text.as_bytes()[8] != b'T' {
        return Err("Use YYYYMMDDTHHMMSS for DTSTART and UNTIL".into());
    }
    let dt = DateTime::strptime("%Y%m%dT%H%M%S", text).map_err(|e| e.to_string())?;
    if dt.year() < 100 {
        return Err("DTSTART or UNTIL year precedes 0100".into());
    }
    Ok(dt)
}

fn weekday(value: &str) -> Result<i8, String> {
    match value {
        "MO" => Ok(0),
        "TU" => Ok(1),
        "WE" => Ok(2),
        "TH" => Ok(3),
        "FR" => Ok(4),
        "SA" => Ok(5),
        "SU" => Ok(6),
        _ => Err("Invalid RRULE weekday".into()),
    }
}

fn list<T: Copy + Ord + Default + std::str::FromStr>(
    value: Option<&str>,
    min: T,
    max: T,
) -> Result<Vec<T>, String> {
    let Some(text) = value else { return Ok(vec![]) };
    let mut values = Vec::new();
    for part in text.split(',') {
        let item = part.parse::<T>().map_err(|_| "Invalid RRULE integer")?;
        if item < min
            || item > max
            || (min < T::default() && item == T::default())
            || values.contains(&item)
        {
            return Err("Invalid or duplicate RRULE value".into());
        }
        values.push(item);
    }
    values.sort_unstable();
    Ok(values)
}

pub(super) fn instant(zone: &TimeZone, dt: DateTime) -> Option<i64> {
    let stamp = zone.to_ambiguous_timestamp(dt);
    if matches!(stamp.offset(), AmbiguousOffset::Gap { .. }) {
        return None;
    }
    Some(stamp.earlier().ok()?.as_millisecond())
}

fn civil_ms(dt: DateTime) -> Option<i64> {
    instant(&TimeZone::UTC, dt)
}

impl TryFrom<Spec> for RRule {
    type Error = String;
    fn try_from(spec: Spec) -> Result<Self, String> {
        if spec.rrule.len() > 2048 || !spec.rrule.is_ascii() {
            return Err("Use an ASCII RRULE of at most 2048 bytes".into());
        }
        let mut lines = spec.rrule.lines();
        let (zone, start) = lines
            .next()
            .and_then(|line| line.split_once(':'))
            .ok_or("Expected DTSTART")?;
        let (zone, start) = if zone == "DTSTART" {
            (
                TimeZone::UTC,
                local(
                    start
                        .strip_suffix('Z')
                        .ok_or("DTSTART needs UTC Z or an IANA TZID")?,
                )?,
            )
        } else {
            let id = zone
                .strip_prefix("DTSTART;TZID=")
                .ok_or("Expected DTSTART with TZID")?;
            (crate::cron::time_zone(id)?, local(start)?)
        };
        if instant(&zone, start).is_none() {
            return Err("DTSTART is not a real local time".into());
        }
        let line = lines
            .next()
            .and_then(|s| s.strip_prefix("RRULE:"))
            .ok_or("Expected RRULE")?;
        if lines.next().is_some() {
            return Err("Expected only DTSTART and RRULE".into());
        }
        let plan = Plan::parse(zone, start, line)?;
        Ok(Self { spec, plan })
    }
}

fn weekdays(freq: Frequency, selectors: Option<&str>) -> Result<Vec<(i8, i8)>, String> {
    let mut days = Vec::new();
    if let Some(weekdays) = selectors {
        for item in weekdays.split(',') {
            let (index, name) = item.split_at(item.len().saturating_sub(2));
            let ordinal = if index.is_empty() {
                0
            } else {
                let n = index.parse::<i8>().map_err(|_| "Invalid ordinal weekday")?;
                if n == 0
                    || n.unsigned_abs() > 53
                    || !matches!(freq, Frequency::Month | Frequency::Year)
                {
                    return Err("Invalid ordinal weekday".into());
                }
                n
            };
            let pair = (ordinal, weekday(name)?);
            if days.contains(&pair) {
                return Err("Duplicate RRULE weekday".into());
            }
            days.push(pair);
        }
    }
    Ok(days)
}

impl Plan {
    fn parse(zone: TimeZone, start: DateTime, line: &str) -> Result<Self, String> {
        let mut fields = BTreeMap::new();
        for part in line.split(';') {
            let (k, v) = part.split_once('=').ok_or("Expected an RRULE name=value")?;
            if fields.insert(k, v).is_some() {
                return Err("Duplicate RRULE property".into());
            }
        }
        let freq = Frequency::parse(fields.remove("FREQ"))?;
        let interval = fields
            .remove("INTERVAL")
            .unwrap_or("1")
            .parse::<i64>()
            .map_err(|_| "Invalid RRULE interval")?;
        let count = fields
            .remove("COUNT")
            .map(str::parse::<u16>)
            .transpose()
            .map_err(|_| "Invalid RRULE count")?;
        let until = fields
            .remove("UNTIL")
            .map(|text| local(text.strip_suffix('Z').ok_or("UNTIL requires UTC")?))
            .transpose()?
            .and_then(civil_ms);
        if !(1..=9_007_199_254_740_991).contains(&interval)
            || count.is_some_and(|c| c == 0 || c > 1000 || until.is_some())
        {
            return Err("Invalid RRULE interval, count or until".into());
        }
        let week_start = weekday(fields.remove("WKST").unwrap_or("MO"))?;
        if !fields.is_empty() && matches!(freq, Frequency::Minute | Frequency::Hour) {
            return Err("Minutely/hourly rules do not accept BY selectors".into());
        }
        let positions: Vec<i16> = list(fields.remove("BYSETPOS"), -366, 366)?;
        if positions.len() > 31 || !positions.is_empty() && fields.is_empty() {
            return Err("Use up to 31 BYSETPOS values with another BY part".into());
        }
        let days = weekdays(freq, fields.remove("BYDAY"))?;
        let month_days = list(fields.remove("BYMONTHDAY"), -31, 31)?;
        if !month_days.is_empty() && !matches!(freq, Frequency::Month | Frequency::Year) {
            return Err("BYMONTHDAY requires a monthly or yearly rule".into());
        }
        let weeks = list(fields.remove("BYWEEKNO"), -53, 53)?;
        let year_days = list(fields.remove("BYYEARDAY"), -366, 366)?;
        if (!weeks.is_empty() || !year_days.is_empty()) && freq != Frequency::Year {
            return Err("BYWEEKNO and BYYEARDAY require YEARLY".into());
        }
        if !weeks.is_empty() && days.iter().any(|(ordinal, _)| *ordinal != 0) {
            return Err("BYWEEKNO does not accept ordinal weekdays".into());
        }
        let months = list(fields.remove("BYMONTH"), 1, 12)?;
        let mut hours = list(fields.remove("BYHOUR"), 0, 23)?;
        let mut minutes = list(fields.remove("BYMINUTE"), 0, 59)?;
        let seconds = list(fields.remove("BYSECOND"), 0, 59)?;
        if !fields.is_empty() || seconds.len() > 1 {
            return Err("Unsupported RRULE property or multiple seconds".into());
        }
        if hours.is_empty() {
            hours.push(start.hour());
        }
        if minutes.is_empty() {
            minutes.push(start.minute());
        }
        let second = seconds.first().copied().unwrap_or(start.second());
        let plan = Self {
            zone,
            start,
            freq,
            interval,
            count,
            until,
            week_start,
            days,
            month_days,
            year_days,
            weeks,
            positions,
            months,
            hours,
            minutes,
            second,
        };
        let bound = plan.period_capacity();
        if bound > 10_080
            || plan
                .positions
                .iter()
                .any(|n| usize::from(n.unsigned_abs()) > bound)
        {
            return Err(
                "Too many candidates or unavailable BYSETPOS in a single RRULE period".into(),
            );
        }
        Ok(plan)
    }

    // Each unnumbered weekday occurs at most five times per month, or 53
    // times per year. A week number can also match days in the adjacent year.
    fn period_capacity(&self) -> usize {
        let time_count = self.hours.len() * self.minutes.len();
        let mut limit = match self.freq {
            Frequency::Week => 7,
            Frequency::Month => 31,
            Frequency::Year => 366,
            _ => 1,
        };
        if !self.year_days.is_empty() {
            limit = limit.min(self.year_days.len());
        }
        if !self.weeks.is_empty() {
            limit = limit.min(9 * self.weeks.len());
        }
        let by_month = if self.freq == Frequency::Year {
            if self.months.is_empty() {
                12
            } else {
                limit = limit.min(31 * self.months.len());
                self.months.len()
            }
        } else {
            1
        };
        if !self.month_days.is_empty() {
            limit = limit.min(self.month_days.len() * by_month);
        }
        if !self.days.is_empty() {
            let (periods, weekdays) = match self.freq {
                Frequency::Year if self.months.is_empty() => (1, 53),
                Frequency::Week => (1, 1),
                _ => (by_month, 5),
            };
            limit = limit.min(
                periods
                    * self
                        .days
                        .iter()
                        .map(|&(n, _)| if n == 0 { weekdays } else { 1 })
                        .sum::<usize>(),
            );
        }
        time_count * limit
    }

    fn matches_date(&self, date: Date) -> bool {
        if !self.months.is_empty() && !self.months.contains(&date.month()) {
            return false;
        }
        if !self.year_days.is_empty()
            && !self.year_days.contains(&date.day_of_year())
            && !self
                .year_days
                .contains(&(date.day_of_year() - date.days_in_year() - 1))
        {
            return false;
        }
        if !self.weeks.is_empty() {
            let (week, total) = week_number(date, self.week_start);
            if !self.weeks.contains(&week) && !self.weeks.contains(&(week - total - 1)) {
                return false;
            }
        }
        if self.days.is_empty()
            && self.month_days.is_empty()
            && self.weeks.is_empty()
            && self.year_days.is_empty()
        {
            if self.freq == Frequency::Week {
                return date.weekday() == self.start.weekday();
            }
            if self.freq == Frequency::Year
                && self.months.is_empty()
                && date.month() != self.start.month()
            {
                return false;
            }
            if matches!(self.freq, Frequency::Month | Frequency::Year) {
                return date.day() == self.start.day();
            }
        }
        if !self.month_days.is_empty()
            && !self.month_days.contains(&date.day())
            && !self
                .month_days
                .contains(&(date.day() - date.days_in_month() - 1))
        {
            return false;
        }
        self.days.is_empty()
            || self.days.iter().any(|&(ordinal, weekday)| {
                if date.weekday().to_monday_zero_offset() != weekday {
                    return false;
                }
                if ordinal == 0 {
                    return true;
                }
                let (index, total) = if self.freq == Frequency::Year && self.months.is_empty() {
                    (date.day_of_year(), date.days_in_year())
                } else {
                    (i16::from(date.day()), i16::from(date.days_in_month()))
                };
                let n = if ordinal > 0 {
                    (index - 1) / 7 + 1
                } else {
                    -((total - index) / 7 + 1)
                };
                i16::from(ordinal) == n
            })
    }

    /// Start the scan at an interval-aligned period near the requested
    /// instant. A finite COUNT always starts at DTSTART to count real runs.
    fn aligned(&self, edge: Date) -> Option<Date> {
        let anchor = self.start.date();
        let (base, delta) = match self.freq {
            Frequency::Day => (anchor, day_number(edge) - day_number(anchor)),
            Frequency::Week => {
                let offset =
                    (anchor.weekday().to_monday_zero_offset() - self.week_start).rem_euclid(7);
                let base = anchor.checked_sub(Span::new().days(offset)).ok()?;
                (base, (day_number(edge) - day_number(base)) / 7)
            }
            Frequency::Month => (
                anchor.first_of_month(),
                i64::from(edge.year() - anchor.year()) * 12
                    + i64::from(edge.month() - anchor.month()),
            ),
            Frequency::Year => (
                anchor.first_of_year(),
                i64::from(edge.year() - anchor.year()),
            ),
            _ => unreachable!("calendar frequency"),
        };
        self.advance(base, delta.max(0) / self.interval)
    }

    fn advance(&self, date: Date, periods: i64) -> Option<Date> {
        let units = self.interval.checked_mul(periods)?;
        let span = match self.freq {
            Frequency::Day => Span::new().try_days(units),
            Frequency::Week => Span::new().try_weeks(units),
            Frequency::Month => Span::new().try_months(units),
            Frequency::Year => Span::new().try_years(units),
            _ => unreachable!("calendar frequency"),
        };
        date.checked_add(span.ok()?).ok()
    }

    fn calendar(&self, edge: Date, forward: bool, mut visit: impl FnMut(DateTime) -> bool) {
        let mut dates = Vec::new();
        let mut indices = Vec::new();
        let Some(mut date) = self.aligned(if self.count.is_some() {
            self.start.date()
        } else {
            edge
        }) else {
            return;
        };
        // Gregorian date selectors repeat every 400 years. Only bound a
        // sequence of empty periods, never the lifetime of a valid rule.
        let cycle = match self.freq {
            Frequency::Year => 400,
            Frequency::Month => 4800,
            Frequency::Week => 20_871,
            _ => 146_097,
        };
        let mut empty = 0;
        let times = self.hours.len() * self.minutes.len();
        loop {
            let length = match self.freq {
                Frequency::Year => date.days_in_year(),
                Frequency::Month => i16::from(date.days_in_month()),
                Frequency::Week => 7,
                _ => 1,
            };
            dates.clear();
            let mut day = date;
            for _ in 0..length {
                if self.matches_date(day) {
                    dates.push(day);
                }
                let Ok(tomorrow) = day.tomorrow() else {
                    break;
                };
                day = tomorrow;
            }
            let count = dates.len() * times;
            indices.clear();
            for &n in &self.positions {
                let pos = usize::from(n.unsigned_abs());
                if pos <= count {
                    indices.push(if n > 0 { pos - 1 } else { count - pos });
                }
            }
            indices.sort_unstable();
            indices.dedup();
            let selected = if self.positions.is_empty() {
                count
            } else {
                indices.len()
            };
            if selected == 0 {
                empty += 1;
                if empty >= cycle {
                    return;
                }
            } else {
                empty = 0;
            }
            for k in 0..selected {
                let position = if forward { k } else { selected - 1 - k };
                let index = if self.positions.is_empty() {
                    position
                } else {
                    indices[position]
                };
                let day = dates[index / times];
                let hour = self.hours[(index % times) / self.minutes.len()];
                let minute = self.minutes[index % self.minutes.len()];
                if visit(day.at(hour, minute, self.second, 0)) {
                    return;
                }
            }
            if !forward && date <= self.start.date() {
                return;
            }
            let Some(other) = self.advance(date, if forward { 1 } else { -1 }) else {
                return;
            };
            date = other;
        }
    }

    fn find(&self, boundary: i64, next: bool) -> Option<u64> {
        if next && self.until.is_some_and(|until| boundary >= until) {
            return None;
        }
        let stamp = Timestamp::from_millisecond(if next {
            boundary
        } else {
            boundary.min(self.until.unwrap_or(i64::MAX))
        })
        .ok()?;
        let mut edge = self.zone.to_datetime(stamp);
        if let AmbiguousOffset::Fold { before, after } =
            self.zone.to_ambiguous_timestamp(edge).offset()
            && self.zone.to_offset(stamp) == after
        {
            edge = before.to_datetime(stamp);
        }
        let forward = next || self.count.is_some();
        let mut remaining = self.count.unwrap_or(u16::MAX);
        let mut latest = None;
        let mut try_time = |dt: DateTime| {
            if dt < self.start {
                return !forward;
            }
            let Some(at) = instant(&self.zone, dt) else {
                return false;
            };
            if self.until.is_some_and(|until| at > until) {
                return forward;
            }
            if (at > boundary) == next {
                latest = u64::try_from(at).ok();
                if next || !forward {
                    return true;
                }
            } else if !next && forward {
                return true;
            }
            if self.count.is_none() {
                return false;
            }
            remaining -= 1;
            remaining == 0
        };
        if matches!(self.freq, Frequency::Minute | Frequency::Hour) {
            let first = civil_ms(self.start)?;
            let stride = self
                .interval
                .saturating_mul(if self.freq == Frequency::Minute {
                    60_000
                } else {
                    3_600_000
                });
            let mut index = if self.count.is_some() {
                0
            } else {
                ((civil_ms(edge)? - first) / stride).max(0)
            };
            while index >= 0 {
                let Some(stamp) = index
                    .checked_mul(stride)
                    .and_then(|delta| first.checked_add(delta))
                    .and_then(|time| Timestamp::from_millisecond(time).ok())
                else {
                    break;
                };
                if try_time(TimeZone::UTC.to_datetime(stamp)) {
                    break;
                }
                index += if forward { 1 } else { -1 };
            }
        } else {
            self.calendar(edge.date(), forward, try_time);
        }
        latest
    }
}

fn first_day(year: i16) -> i64 {
    let y = i64::from(year) - 1;
    y * 365 + y / 4 - y / 100 + y / 400 + 1
}
fn day_number(date: Date) -> i64 {
    first_day(date.year()) + i64::from(date.day_of_year()) - 1
}

fn week_number(date: Date, week_start: i8) -> (i8, i8) {
    // Week 1 contains January 4, regardless of the chosen first weekday.
    let first_week = |year| {
        let jan4 = first_day(year) + 3;
        jan4 - (jan4 - 1 - i64::from(week_start)).rem_euclid(7)
    };
    let day = day_number(date);
    let mut year = date.year();
    if day < first_week(year) {
        year -= 1;
    } else if day >= first_week(year + 1) {
        year += 1;
    }
    let first = first_week(year);
    (
        ((day - first) / 7 + 1).try_into().expect("week"),
        ((first_week(year + 1) - first) / 7)
            .try_into()
            .expect("weeks per year"),
    )
}

impl RRule {
    pub(super) fn next_after(&self, ms: u64) -> Option<u64> {
        self.plan.find(ms.try_into().ok()?, true)
    }
    pub(super) fn latest_due(&self, now: u64, floor: u64) -> u64 {
        i64::try_from(now)
            .ok()
            .and_then(|at| self.plan.find(at, false))
            .unwrap_or(floor)
            .max(floor)
    }
}
