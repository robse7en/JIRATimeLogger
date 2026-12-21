// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Pacific::Auckland;
use jtl_core::time::{
    jira_started, local_day_bounds, local_to_utc, offset_seconds, split_by_local_day,
};

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn time(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).unwrap()
}

#[test]
fn started_carries_the_local_offset_jira_expects() {
    // 09:00 on 21 December in Auckland is daylight time, +13:00.
    let instant = local_to_utc(date(2026, 12, 21), time(9, 0), &Auckland);

    assert_eq!(
        jira_started(instant, &Auckland),
        "2026-12-21T09:00:00.000+1300"
    );
}

#[test]
fn started_uses_the_offset_of_the_day_worked_not_today() {
    // A manual entry for a winter day, made in summer, must say +12:00.
    let instant = local_to_utc(date(2026, 7, 1), time(9, 0), &Auckland);

    assert_eq!(
        jira_started(instant, &Auckland),
        "2026-07-01T09:00:00.000+1200"
    );
    assert_eq!(offset_seconds(instant, &Auckland), 12 * 3600);
}

#[test]
fn the_day_clocks_go_back_is_25_hours_long() {
    // New Zealand daylight time ends on 5 April 2026.
    let (start, end) = local_day_bounds(date(2026, 4, 5), &Auckland);

    assert_eq!((end - start).num_hours(), 25);
}

#[test]
fn the_day_clocks_go_forward_is_23_hours_long() {
    // New Zealand daylight time starts on 27 September 2026.
    let (start, end) = local_day_bounds(date(2026, 9, 27), &Auckland);

    assert_eq!((end - start).num_hours(), 23);
}

#[test]
fn a_time_skipped_by_daylight_saving_moves_to_the_first_real_time() {
    // 02:30 doesn't exist on 27 September 2026 in Auckland (02:00 jumps to 03:00).
    let instant = local_to_utc(date(2026, 9, 27), time(2, 30), &Auckland);

    assert_eq!(
        jira_started(instant, &Auckland),
        "2026-09-27T03:00:00.000+1300"
    );
}

#[test]
fn a_timer_past_midnight_counts_on_each_day_it_ran() {
    // 22:00 on 21 Dec to 01:30 on 22 Dec, Auckland time.
    let start = local_to_utc(date(2026, 12, 21), time(22, 0), &Auckland);
    let end = local_to_utc(date(2026, 12, 22), time(1, 30), &Auckland);

    let parts = split_by_local_day(start, end, &Auckland);

    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].date, date(2026, 12, 21));
    assert_eq!(parts[0].seconds(), 2 * 3600);
    assert_eq!(parts[1].date, date(2026, 12, 22));
    assert_eq!(parts[1].seconds(), 90 * 60);
}

#[test]
fn time_within_one_day_is_not_split() {
    let start = Utc.with_ymd_and_hms(2026, 12, 20, 21, 0, 0).unwrap();
    let end = Utc.with_ymd_and_hms(2026, 12, 20, 22, 0, 0).unwrap();

    let parts = split_by_local_day(start, end, &Auckland);

    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].seconds(), 3600);
}
