//! The Log time dialog's last line: exactly what will be sent, with the offset Jira gets.

use chrono::{Local, NaiveDate, NaiveTime};
use jtl_core::time::{format_duration, local_to_utc, offset_seconds, round_to_minute};
use jtl_core::tracking::posting::TimerDraft;

/// "Sends 1h 00m on Mon 21 Dec, started 09:00 (+13:00)."
pub(super) fn manual_summary(
    date: Option<NaiveDate>,
    start: Option<NaiveTime>,
    minutes: i64,
) -> String {
    let (Some(date), Some(start)) = (date, start) else {
        return String::new();
    };
    let instant = local_to_utc(date, start, &Local);
    format!(
        "Sends {} on {}, started {} ({}).",
        format_duration(minutes * 60),
        date.format("%a %-d %b"),
        instant.with_timezone(&Local).format("%H:%M"),
        offset_label(offset_seconds(instant, &Local)),
    )
}

pub(super) fn timer_summary(timer: Option<&TimerDraft>, touched: bool, minutes: i64) -> String {
    let Some(timer) = timer else {
        return String::new();
    };
    let parts: Vec<String> = timer
        .days
        .iter()
        .map(|day| {
            let seconds = if touched && timer.days.len() == 1 {
                minutes * 60
            } else {
                day.seconds
            };
            format!(
                "{} on {} from {} ({})",
                format_duration(round_to_minute(seconds)),
                day.date.format("%a %-d %b"),
                day.started.with_timezone(&Local).format("%H:%M"),
                offset_label(offset_seconds(day.started, &Local)),
            )
        })
        .collect();
    let stop = if timer.running {
        " Stops the timer."
    } else {
        ""
    };
    format!("Sends {}.{stop}", parts.join("; "))
}

/// "+13:00".
fn offset_label(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let minutes = seconds.unsigned_abs() / 60;
    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
}
