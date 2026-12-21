//! The records the app keeps: tasks, segments of tracked time, and worklogs.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::issue_key::IssueKey;

/// Whether one timer or several can run at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimerMode {
    /// Starting a timer stops the one that's running.
    #[default]
    Single,
    /// Timers run independently.
    Multiple,
}

impl TimerMode {
    /// The value stored in settings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Multiple => "multiple",
        }
    }

    /// Reads a stored value. Anything unknown is the default, single.
    pub fn parse(text: &str) -> Self {
        match text {
            "multiple" => Self::Multiple,
            _ => Self::Single,
        }
    }
}

/// Jira's status category, which is the same on every workflow (status names aren't).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusCategory {
    /// Not started (`new`).
    ToDo,
    /// Being worked on (`indeterminate`).
    InProgress,
    /// Finished (`done`).
    Done,
}

impl StatusCategory {
    /// Jira's category key.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ToDo => "new",
            Self::InProgress => "indeterminate",
            Self::Done => "done",
        }
    }

    /// Reads Jira's category key. Unknown keys count as to do.
    pub fn parse(key: &str) -> Self {
        match key {
            "indeterminate" => Self::InProgress,
            "done" => Self::Done,
            _ => Self::ToDo,
        }
    }
}

/// An issue on the task list, with the details last fetched from Jira.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The issue key.
    pub key: IssueKey,
    /// The issue summary.
    pub summary: String,
    /// The status name, as Jira shows it.
    pub status: String,
    /// The status category.
    pub status_category: StatusCategory,
    /// The project key.
    pub project: String,
    /// The issue type name.
    pub issue_type: String,
}

/// How a segment was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentOrigin {
    /// By a timer.
    Timer,
    /// Entered by hand.
    Manual,
}

impl SegmentOrigin {
    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Manual => "manual",
        }
    }
}

/// A stretch of tracked time on one issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// The local row ID.
    pub id: i64,
    /// The issue.
    pub issue_key: IssueKey,
    /// When it started.
    pub start: DateTime<Utc>,
    /// When it ended, or `None` while its timer runs.
    pub end: Option<DateTime<Utc>>,
    /// Timer or manual.
    pub origin: SegmentOrigin,
    /// The worklog it was posted in, or `None` while unposted.
    pub worklog_id: Option<WorklogId>,
}

impl Segment {
    /// The end, or `now` for a running segment.
    pub fn end_or(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.end.unwrap_or(now).max(self.start)
    }
}

/// A change to one finished, unposted segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentChange {
    /// Give it a new start and end.
    Move {
        /// The segment.
        id: i64,
        /// The new start.
        start: DateTime<Utc>,
        /// The new end.
        end: DateTime<Utc>,
    },
    /// Remove it.
    Delete {
        /// The segment.
        id: i64,
    },
}

/// A worklog's local ID: a UUID made before anything is sent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorklogId(String);

impl WorklogId {
    /// A new random ID.
    pub fn new_random() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    /// Wraps a stored ID.
    pub fn from_stored(text: String) -> Self {
        Self(text)
    }

    /// The ID as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What Jira should do to the issue's remaining estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EstimateAdjustment {
    /// Reduce it by the time logged (Jira's default).
    #[default]
    Auto,
    /// Leave it unchanged.
    Leave,
    /// Set it to this many seconds.
    SetTo(i64),
    /// Reduce it by this many seconds.
    ReduceBy(i64),
}

impl EstimateAdjustment {
    /// Jira's `adjustEstimate` value, which is also what's stored.
    pub fn mode(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Leave => "leave",
            Self::SetTo(_) => "new",
            Self::ReduceBy(_) => "manual",
        }
    }

    /// The seconds for "set to" and "reduce by".
    pub fn seconds(self) -> Option<i64> {
        match self {
            Self::SetTo(seconds) | Self::ReduceBy(seconds) => Some(seconds),
            Self::Auto | Self::Leave => None,
        }
    }

    /// Rebuilds a stored value. An unknown mode, or a missing value, falls back to auto.
    pub fn from_stored(mode: &str, seconds: Option<i64>) -> Self {
        match (mode, seconds) {
            ("leave", _) => Self::Leave,
            ("new", Some(s)) => Self::SetTo(s),
            ("manual", Some(s)) => Self::ReduceBy(s),
            _ => Self::Auto,
        }
    }
}

/// Where a worklog is in the outbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorklogState {
    /// Waiting to be sent.
    Pending,
    /// Being sent now (or the app stopped while sending).
    Sending,
    /// On Jira.
    Posted,
    /// The last attempt failed. Retried automatically if `next_attempt_at` is set.
    Failed,
}

impl WorklogState {
    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Posted => "posted",
            Self::Failed => "failed",
        }
    }

    /// Reads a stored value.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pending" => Some(Self::Pending),
            "sending" => Some(Self::Sending),
            "posted" => Some(Self::Posted),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// The content of a worklog, fixed when it's created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWorklog {
    /// The local ID.
    pub id: WorklogId,
    /// The issue.
    pub issue_key: IssueKey,
    /// When the work started.
    pub started: DateTime<Utc>,
    /// The local UTC offset at `started`, for Jira's `started` field.
    pub tz_offset_seconds: i32,
    /// Time spent, in whole minutes' worth of seconds.
    pub seconds: i64,
    /// The comment. Empty for none.
    pub comment: String,
    /// What to do to the remaining estimate.
    pub estimate: EstimateAdjustment,
}

/// A worklog and where it is in the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worklog {
    /// What's posted.
    pub content: NewWorklog,
    /// Where it is in the outbox.
    pub state: WorklogState,
    /// Jira's ID, once posted.
    pub jira_worklog_id: Option<String>,
    /// Why the last attempt failed.
    pub error: Option<String>,
    /// How many times sending was started.
    pub attempts: i64,
    /// When the outbox may try again.
    pub next_attempt_at: Option<DateTime<Utc>>,
}
