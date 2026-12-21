//! The task list: adding issues, hiding them, and the totals shown for each.

use std::sync::Arc;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use thiserror::Error;

use super::model::Task;
use crate::connection::{ConnectionError, SessionProvider};
use crate::issue_key::{IssueKey, search_jql};
use crate::jira::{IssueApi, JiraError};
use crate::store::{OutboxSummary, SegmentRepo, StoreError, TaskRepo, WorklogRepo};
use crate::time::{Clock, local_date, local_day_bounds, overlap_seconds};

/// How many search results to show.
const SEARCH_LIMIT: u32 = 10;

/// Why a task-list action failed.
#[derive(Debug, Error)]
pub enum TaskError {
    /// The local database failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Signing in to Jira failed.
    #[error(transparent)]
    Connection(#[from] ConnectionError),
    /// Jira refused or couldn't be reached.
    #[error(transparent)]
    Jira(#[from] JiraError),
    /// The task still has time that isn't on Jira.
    #[error(
        "{key} still has unposted time or a running timer. Send or delete that time (Edit), \
         and stop the timer, first."
    )]
    HasUnpostedTime {
        /// The issue.
        key: String,
    },
}

/// One row of the task list, with what's needed to show its times at any moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    /// The issue.
    pub task: Task,
    /// When its running timer started, if it's running.
    pub running_since: Option<DateTime<Utc>>,
    /// Time posted (or queued) today.
    posted_today: i64,
    /// Finished, unposted time that falls today.
    unposted_today: i64,
    /// All finished, unposted time.
    unposted: i64,
    /// How many finished, unposted segments there are (even zero-length ones).
    entries: usize,
    /// Today, in UTC.
    day: (DateTime<Utc>, DateTime<Utc>),
}

impl TaskRow {
    /// Everything logged today, including a running timer up to `now`.
    pub fn today_seconds(&self, now: DateTime<Utc>) -> i64 {
        let running = self.running_since.map_or(0, |since| {
            overlap_seconds(since, now, self.day.0, self.day.1)
        });
        self.posted_today + self.unposted_today + running
    }

    /// Time not yet posted, including a running timer up to `now`.
    pub fn unposted_seconds(&self, now: DateTime<Utc>) -> i64 {
        self.unposted + self.elapsed_seconds(now)
    }

    /// Whether it has finished, unposted entries that can be edited, even zero-length ones
    /// (a double-clicked timer), so they can always be deleted.
    pub fn has_entries(&self) -> bool {
        self.entries > 0
    }

    /// How long the running timer has run, or zero.
    pub fn elapsed_seconds(&self, now: DateTime<Utc>) -> i64 {
        self.running_since
            .map_or(0, |since| (now - since).num_seconds().max(0))
    }
}

/// The task list and today's totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    /// The local day the totals are for.
    pub today: NaiveDate,
    /// The visible tasks, oldest first.
    pub rows: Vec<TaskRow>,
    /// The outbox counts.
    pub outbox: OutboxSummary,
}

impl Board {
    /// Everything logged today across all tasks.
    pub fn today_seconds(&self, now: DateTime<Utc>) -> i64 {
        self.rows.iter().map(|row| row.today_seconds(now)).sum()
    }

    /// Everything unposted across all tasks.
    pub fn unposted_seconds(&self, now: DateTime<Utc>) -> i64 {
        self.rows.iter().map(|row| row.unposted_seconds(now)).sum()
    }
}

/// Adds, hides and lists tasks.
pub struct TaskService {
    tasks: Arc<dyn TaskRepo>,
    segments: Arc<dyn SegmentRepo>,
    worklogs: Arc<dyn WorklogRepo>,
    issues: Arc<dyn IssueApi>,
    sessions: Arc<dyn SessionProvider>,
    clock: Arc<dyn Clock>,
}

/// What [`TaskService`] works with.
pub struct TaskServiceDeps {
    /// The task list.
    pub tasks: Arc<dyn TaskRepo>,
    /// Tracked time.
    pub segments: Arc<dyn SegmentRepo>,
    /// Posted and queued worklogs.
    pub worklogs: Arc<dyn WorklogRepo>,
    /// Jira's issue API.
    pub issues: Arc<dyn IssueApi>,
    /// The signed-in session.
    pub sessions: Arc<dyn SessionProvider>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
}

impl TaskService {
    /// Creates the service.
    pub fn new(deps: TaskServiceDeps) -> Self {
        Self {
            tasks: deps.tasks,
            segments: deps.segments,
            worklogs: deps.worklogs,
            issues: deps.issues,
            sessions: deps.sessions,
            clock: deps.clock,
        }
    }

    /// Fetches the issue from Jira and puts it on the list (showing it again if it was hidden).
    pub async fn add(&self, key: &IssueKey) -> Result<Task, TaskError> {
        let task = self.lookup(key).await?;
        self.tasks.upsert(&task, self.clock.now())?;
        Ok(task)
    }

    /// Fetches the issue from Jira without adding it, to show a typed key as a suggestion.
    pub async fn lookup(&self, key: &IssueKey) -> Result<Task, TaskError> {
        let signed_in = self.sessions.signed_in().await?;
        Ok(self.issues.issue(&signed_in.session, key).await?)
    }

    /// Searches Jira for issues containing `text`.
    pub async fn search(&self, text: &str) -> Result<Vec<Task>, TaskError> {
        let signed_in = self.sessions.signed_in().await?;
        let found = self
            .issues
            .search(&signed_in.session, &search_jql(text), SEARCH_LIMIT)
            .await?;
        Ok(found)
    }

    /// Hides the task. Refused while it has unposted time, so no time is hidden from view.
    pub fn hide(&self, key: &IssueKey) -> Result<(), TaskError> {
        if !self.segments.unposted_for(key)?.is_empty() {
            return Err(TaskError::HasUnpostedTime {
                key: key.to_string(),
            });
        }
        self.tasks.set_hidden(key, true)?;
        Ok(())
    }

    /// The task list with today's totals, for the local day in `zone`.
    pub fn board<Tz: TimeZone>(&self, zone: &Tz) -> Result<Board, TaskError> {
        let now = self.clock.now();
        let today = local_date(now, zone);
        let day = local_day_bounds(today, zone);
        let worklogs = self.worklogs.started_between(day.0, day.1)?;
        let segments = self.segments.unposted()?;
        let rows = self
            .tasks
            .list_visible()?
            .into_iter()
            .map(|task| {
                let mut row = TaskRow {
                    task,
                    running_since: None,
                    posted_today: 0,
                    unposted_today: 0,
                    unposted: 0,
                    entries: 0,
                    day,
                };
                for worklog in worklogs
                    .iter()
                    .filter(|w| w.content.issue_key == row.task.key)
                {
                    row.posted_today += worklog.content.seconds;
                }
                for segment in segments.iter().filter(|s| s.issue_key == row.task.key) {
                    match segment.end {
                        None => row.running_since = Some(segment.start),
                        Some(end) => {
                            row.unposted += (end - segment.start).num_seconds();
                            row.entries += 1;
                            row.unposted_today += overlap_seconds(segment.start, end, day.0, day.1);
                        }
                    }
                }
                row
            })
            .collect();
        Ok(Board {
            today,
            rows,
            outbox: self.worklogs.summary()?,
        })
    }

    /// Visible tasks most recently timed first, for the tray.
    pub fn recent(&self, limit: usize) -> Result<Vec<Task>, TaskError> {
        Ok(self.tasks.recent(limit)?)
    }

    /// The task with this key, if it's on the list.
    pub fn get(&self, key: &IssueKey) -> Result<Option<Task>, TaskError> {
        Ok(self.tasks.get(key)?)
    }
}
