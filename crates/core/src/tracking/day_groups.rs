//! Grouping unposted time by local day, the way posting splits it.

use chrono::{DateTime, TimeZone, Utc};

use super::model::Segment;
use super::posting::{DayDraft, MINIMUM_SECONDS};
use crate::time::{round_to_minute, split_by_local_day};

/// Totals segments (a running one up to `now`) per local day, splitting at midnight the way
/// posting will.
pub(super) fn group_by_day<Tz: TimeZone>(
    segments: &[Segment],
    now: DateTime<Utc>,
    zone: &Tz,
) -> Vec<DayDraft> {
    let mut days: Vec<DayDraft> = Vec::new();
    let parts = segments
        .iter()
        .flat_map(|segment| split_by_local_day(segment.start, segment.end_or(now), zone));
    for part in parts {
        match days.iter_mut().find(|day| day.date == part.date) {
            Some(day) => {
                day.seconds += part.seconds();
                day.started = day.started.min(part.start);
            }
            None => days.push(DayDraft {
                date: part.date,
                started: part.start,
                seconds: part.seconds(),
            }),
        }
    }
    days.sort_by_key(|day| day.date);
    days
}

/// Folds days with under a minute into a neighbour.
pub(super) fn merge_scraps(groups: Vec<(DayDraft, Vec<i64>)>) -> Vec<(DayDraft, Vec<i64>)> {
    let mut merged: Vec<(DayDraft, Vec<i64>)> = Vec::new();
    let mut carried: Option<(DayDraft, Vec<i64>)> = None;
    for (mut day, mut ids) in groups {
        if let Some((scrap, scrap_ids)) = carried.take() {
            day.seconds += scrap.seconds;
            ids.extend(scrap_ids);
        }
        if round_to_minute(day.seconds) < MINIMUM_SECONDS {
            carried = Some((day, ids));
        } else {
            merged.push((day, ids));
        }
    }
    if let Some((scrap, ids)) = carried {
        match merged.last_mut() {
            Some((day, day_ids)) => {
                day.seconds += scrap.seconds;
                day_ids.extend(ids);
            }
            // Under a minute in total: keep it, with its real day and start. A chosen
            // duration can still post it; otherwise check_length reports it.
            None => merged.push((scrap, ids)),
        }
    }
    merged
}
