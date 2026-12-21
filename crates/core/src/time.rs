//! Time: the clock, local days, and how durations and instants are written.
//!
//! Instants are always UTC. A time zone is passed in wherever a local day or offset matters,
//! so the rules can be tested against real zones (including daylight-saving changes) on any
//! machine. The app passes [`chrono::Local`].

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Offset, SubsecRound, TimeZone, Utc};

/// The current time. A trait so tests can control it.
pub trait Clock: Send + Sync {
    /// Now, in UTC.
    fn now(&self) -> DateTime<Utc>;
}

/// The system clock, to whole seconds (what the database stores).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now().trunc_subsecs(0)
    }
}

/// Seconds in a minute, hour.
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;

/// A duration for lists and totals: `0m`, `42m`, `1h 05m`. Minutes are padded once there are
/// hours, so a column of totals lines up. Seconds are dropped, not rounded.
pub fn format_duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let hours = seconds / HOUR;
    let minutes = seconds % HOUR / MINUTE;
    if hours == 0 {
        format!("{minutes}m")
    } else {
        format!("{hours}h {minutes:02}m")
    }
}

/// A duration the way Jira writes it: `42m`, `1h`, `1h 5m`.
pub fn format_jira_duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let hours = seconds / HOUR;
    let minutes = seconds % HOUR / MINUTE;
    match (hours, minutes) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

/// A running timer's elapsed time: `0:42:18`.
pub fn format_clock(seconds: i64) -> String {
    let seconds = seconds.max(0);
    format!(
        "{}:{:02}:{:02}",
        seconds / HOUR,
        seconds % HOUR / MINUTE,
        seconds % MINUTE
    )
}

/// Rounds to the nearest whole minute. Jira keeps worklogs to the minute, and posting whole
/// minutes lets the outbox recognise its own worklog on Jira after a lost response.
pub fn round_to_minute(seconds: i64) -> i64 {
    (seconds.max(0) + MINUTE / 2) / MINUTE * MINUTE
}

/// Jira's `started` field: local time with milliseconds and the offset without a colon,
/// for example `2026-12-21T09:00:00.000+1300`.
pub fn jira_started<Tz: TimeZone>(instant: DateTime<Utc>, zone: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    instant
        .with_timezone(zone)
        .format("%Y-%m-%dT%H:%M:%S%.3f%z")
        .to_string()
}

/// The UTC offset, in seconds, that `zone` had at `instant`.
pub fn offset_seconds<Tz: TimeZone>(instant: DateTime<Utc>, zone: &Tz) -> i32 {
    zone.offset_from_utc_datetime(&instant.naive_utc())
        .fix()
        .local_minus_utc()
}

/// The local calendar day that `instant` falls on.
pub fn local_date<Tz: TimeZone>(instant: DateTime<Utc>, zone: &Tz) -> NaiveDate {
    instant.with_timezone(zone).date_naive()
}

/// The UTC instant of a local wall-clock time.
///
/// In the hour skipped when clocks go forward, the time doesn't exist; the first valid time
/// after it is used. In the hour repeated when clocks go back, the earlier one is used.
pub fn local_to_utc<Tz: TimeZone>(date: NaiveDate, time: NaiveTime, zone: &Tz) -> DateTime<Utc> {
    let mut local = date.and_time(time);
    // Gaps are at most a few hours; step forward a minute at a time until the time exists.
    for _ in 0..(4 * 60) {
        if let Some(instant) = zone.from_local_datetime(&local).earliest() {
            return instant.with_timezone(&Utc);
        }
        local += Duration::minutes(1);
    }
    // No real zone has a gap this long; treat the wall-clock time as UTC rather than fail.
    Utc.from_utc_datetime(&date.and_time(time))
}

/// When the local day starts and ends, in UTC. A day is 23 or 25 hours long when the clocks
/// change.
pub fn local_day_bounds<Tz: TimeZone>(
    date: NaiveDate,
    zone: &Tz,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let start = local_to_utc(date, NaiveTime::MIN, zone);
    let next = date.succ_opt().unwrap_or(date);
    let end = local_to_utc(next, NaiveTime::MIN, zone);
    (start, end)
}

/// One local day's part of a stretch of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayPart {
    /// The local day.
    pub date: NaiveDate,
    /// Where the part starts (UTC).
    pub start: DateTime<Utc>,
    /// Where the part ends (UTC).
    pub end: DateTime<Utc>,
}

impl DayPart {
    /// The part's length in seconds.
    pub fn seconds(&self) -> i64 {
        (self.end - self.start).num_seconds()
    }
}

/// Splits `start..end` at each local midnight, so time worked past midnight counts on the day
/// it was worked. Empty if `end` isn't after `start`.
pub fn split_by_local_day<Tz: TimeZone>(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    zone: &Tz,
) -> Vec<DayPart> {
    let mut parts = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let date = local_date(cursor, zone);
        let (_, day_end) = local_day_bounds(date, zone);
        let part_end = day_end.min(end);
        if part_end <= cursor {
            // Defensive: never loop forever on a zone rule we don't understand.
            break;
        }
        parts.push(DayPart {
            date,
            start: cursor,
            end: part_end,
        });
        cursor = part_end;
    }
    parts
}

/// How many seconds of `start..end` fall inside `from..to`.
pub fn overlap_seconds(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> i64 {
    let begin = start.max(from);
    let finish = end.min(to);
    (finish - begin).num_seconds().max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_pad_minutes_only_once_there_are_hours() {
        assert_eq!(format_duration(0), "0m");
        assert_eq!(format_duration(42 * 60 + 59), "42m");
        assert_eq!(format_duration(65 * 60), "1h 05m");
        assert_eq!(format_duration(-5), "0m");
    }

    #[test]
    fn jira_durations_have_no_padding_or_zero_parts() {
        assert_eq!(format_jira_duration(90 * 60), "1h 30m");
        assert_eq!(format_jira_duration(2 * 3600), "2h");
        assert_eq!(format_jira_duration(5 * 60), "5m");
    }

    #[test]
    fn the_clock_shows_hours_minutes_and_seconds() {
        assert_eq!(format_clock(42 * 60 + 18), "0:42:18");
        assert_eq!(format_clock(10 * 3600 + 5), "10:00:05");
    }

    #[test]
    fn rounding_goes_to_the_nearest_minute() {
        assert_eq!(round_to_minute(89), 60);
        assert_eq!(round_to_minute(90), 120);
        assert_eq!(round_to_minute(29), 0);
    }
}
