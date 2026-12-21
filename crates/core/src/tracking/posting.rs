//! Turning tracked time into worklogs: from a timer, or from a manual entry.
//!
//! Posting never sends anything itself. It snapshots segments into worklog records in one
//! transaction ([`WorklogRepo::snapshot`]); the outbox sends them. So the same time can't be
//! posted twice, however often the user clicks.

use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use thiserror::Error;

use super::day_groups::{group_by_day, merge_scraps};
use super::model::{EstimateAdjustment, NewWorklog, Segment, SegmentOrigin, WorklogId};
use crate::issue_key::IssueKey;
use crate::store::{SegmentRepo, Snapshot, StoreError, WorklogRepo};
use crate::time::{
    Clock, local_date, local_day_bounds, local_to_utc, offset_seconds, round_to_minute,
};

/// The shortest worklog Jira accepts.
pub(super) const MINIMUM_SECONDS: i64 = 60;
/// The longest single entry the app accepts.
pub(super) const MAXIMUM_SECONDS: i64 = 24 * 60 * 60;

/// Why posting failed. Nothing was queued.
#[derive(Debug, Error)]
pub enum PostError {
    /// The local database failed, or the time was already posted.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Less than a minute.
    #[error("There's less than a minute to post. Jira needs at least 1 minute.")]
    TooShort,
    /// More than a day in one entry.
    #[error("An entry can be at most 24 hours.")]
    TooLong,
    /// Nothing unposted on the issue.
    #[error("{key} has no unposted time.")]
    NothingToPost {
        /// The issue.
        key: String,
    },
    /// A changed duration only makes sense for time on one day.
    #[error("This time spans {days} days, so it's posted as one worklog per day as it is.")]
    CannotChangeMultiDay {
        /// How many days.
        days: usize,
    },
}

/// One local day's unposted timer time on an issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayDraft {
    /// The day.
    pub date: NaiveDate,
    /// When the first segment that day started.
    pub started: DateTime<Utc>,
    /// The time, to the second.
    pub seconds: i64,
}

/// What posting an issue's timer time would send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerDraft {
    /// One entry per local day, oldest first.
    pub days: Vec<DayDraft>,
    /// Whether the timer is running (posting stops it first).
    pub running: bool,
}

impl TimerDraft {
    /// The total across days.
    pub fn seconds(&self) -> i64 {
        self.days.iter().map(|day| day.seconds).sum()
    }
}

/// The parts of a worklog the user chooses.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PostOptions {
    /// A replacement duration, allowed when the time is all on one day.
    pub seconds: Option<i64>,
    /// The comment. Empty for none.
    pub comment: String,
    /// What to do to the remaining estimate.
    pub estimate: EstimateAdjustment,
}

/// A manual entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualEntry {
    /// The issue.
    pub key: IssueKey,
    /// The local day worked.
    pub date: NaiveDate,
    /// The local start time.
    pub start: NaiveTime,
    /// Time spent.
    pub seconds: i64,
    /// Comment and estimate, used if it's posted now.
    pub options: PostOptions,
    /// Post now, or keep it as unposted time.
    pub post: bool,
}

/// Creates worklogs from tracked time.
pub struct PostService {
    segments: Arc<dyn SegmentRepo>,
    worklogs: Arc<dyn WorklogRepo>,
    clock: Arc<dyn Clock>,
}

impl PostService {
    /// Creates the service.
    pub fn new(
        segments: Arc<dyn SegmentRepo>,
        worklogs: Arc<dyn WorklogRepo>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            segments,
            worklogs,
            clock,
        }
    }

    /// What posting the issue's unposted time now would send, a running timer included.
    pub fn timer_draft<Tz: TimeZone>(
        &self,
        key: &IssueKey,
        zone: &Tz,
    ) -> Result<TimerDraft, PostError> {
        let now = self.clock.now();
        let segments = self.segments.unposted_for(key)?;
        let running = segments.iter().any(|s| s.end.is_none());
        Ok(TimerDraft {
            days: group_by_day(&segments, now, zone),
            running,
        })
    }

    /// Stops the issue's timer and queues its unposted time: one worklog per local day.
    pub fn post_timer<Tz: TimeZone>(
        &self,
        key: &IssueKey,
        options: &PostOptions,
        zone: &Tz,
    ) -> Result<Vec<WorklogId>, PostError> {
        let now = self.clock.now();
        self.segments.stop(key, now)?;
        self.split_at_midnights(key, zone)?;
        let segments = self.segments.unposted_for(key)?;
        if segments.is_empty() {
            return Err(PostError::NothingToPost {
                key: key.to_string(),
            });
        }
        let snapshots = day_snapshots(key, &segments, options, zone)?;
        let ids = snapshots.iter().map(|s| s.worklog.id.clone()).collect();
        self.worklogs.snapshot(&snapshots, now)?;
        Ok(ids)
    }

    /// Saves a manual entry, and queues it if `post` is set. A posted entry is one worklog on
    /// the chosen date, even if it runs past midnight.
    pub fn add_manual<Tz: TimeZone>(
        &self,
        entry: &ManualEntry,
        zone: &Tz,
    ) -> Result<Option<WorklogId>, PostError> {
        let seconds = check_length(entry.seconds)?;
        let start = local_to_utc(entry.date, entry.start, zone);
        let end = start + Duration::seconds(seconds);
        let segment = self
            .segments
            .add_closed(&entry.key, start, end, SegmentOrigin::Manual)?;
        if !entry.post {
            return Ok(None);
        }
        let worklog = new_worklog(&entry.key, start, seconds, &entry.options, zone);
        let id = worklog.id.clone();
        let snapshot = Snapshot {
            worklog,
            segment_ids: vec![segment.id],
        };
        self.worklogs.snapshot(&[snapshot], self.clock.now())?;
        Ok(Some(id))
    }

    /// Splits each finished, unposted segment of the issue at the local midnights it crosses.
    fn split_at_midnights<Tz: TimeZone>(
        &self,
        key: &IssueKey,
        zone: &Tz,
    ) -> Result<(), StoreError> {
        for segment in self.segments.unposted_for(key)? {
            let Some(end) = segment.end else {
                continue;
            };
            // Split at the first midnight, then keep splitting the later part.
            let (mut id, mut start) = (segment.id, segment.start);
            loop {
                let (_, midnight) = local_day_bounds(local_date(start, zone), zone);
                if midnight >= end || midnight <= start {
                    break;
                }
                let Some(later) = self.segments.split_at(id, midnight)? else {
                    break;
                };
                (id, start) = (later, midnight);
            }
        }
        Ok(())
    }
}

fn check_length(seconds: i64) -> Result<i64, PostError> {
    let rounded = round_to_minute(seconds);
    if rounded < MINIMUM_SECONDS {
        return Err(PostError::TooShort);
    }
    if rounded > MAXIMUM_SECONDS {
        return Err(PostError::TooLong);
    }
    Ok(rounded)
}

/// One snapshot per local day. A day with under a minute rides along with the next day (or
/// the previous one, if it's last), so no scrap of time is left unpostable.
fn day_snapshots<Tz: TimeZone>(
    key: &IssueKey,
    segments: &[Segment],
    options: &PostOptions,
    zone: &Tz,
) -> Result<Vec<Snapshot>, PostError> {
    let mut groups: Vec<(DayDraft, Vec<i64>)> = Vec::new();
    for segment in segments {
        let Some(end) = segment.end else {
            continue;
        };
        let date = local_date(segment.start, zone);
        let seconds = (end - segment.start).num_seconds();
        match groups.iter_mut().find(|(day, _)| day.date == date) {
            Some((day, ids)) => {
                day.seconds += seconds;
                ids.push(segment.id);
            }
            None => groups.push((
                DayDraft {
                    date,
                    started: segment.start,
                    seconds,
                },
                vec![segment.id],
            )),
        }
    }
    groups.sort_by_key(|(day, _)| day.date);
    let groups = merge_scraps(groups);
    if options.seconds.is_some() && groups.len() > 1 {
        return Err(PostError::CannotChangeMultiDay { days: groups.len() });
    }
    groups
        .into_iter()
        .map(|(day, segment_ids)| {
            let seconds = check_length(options.seconds.unwrap_or(day.seconds))?;
            Ok(Snapshot {
                worklog: new_worklog(key, day.started, seconds, options, zone),
                segment_ids,
            })
        })
        .collect()
}

fn new_worklog<Tz: TimeZone>(
    key: &IssueKey,
    started: DateTime<Utc>,
    seconds: i64,
    options: &PostOptions,
    zone: &Tz,
) -> NewWorklog {
    NewWorklog {
        id: WorklogId::new_random(),
        issue_key: key.clone(),
        started,
        tz_offset_seconds: offset_seconds(started, zone),
        seconds,
        comment: options.comment.trim().to_owned(),
        estimate: options.estimate,
    }
}
