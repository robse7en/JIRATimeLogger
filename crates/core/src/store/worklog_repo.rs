//! Worklogs and the outbox queue.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::StoreError;
use super::db::{Database, from_db, to_db};
use crate::issue_key::IssueKey;
use crate::tracking::model::{EstimateAdjustment, NewWorklog, Worklog, WorklogId, WorklogState};

/// One worklog to create and the unposted segments it takes.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The worklog.
    pub worklog: NewWorklog,
    /// The segments it covers. Each must be finished and unposted.
    pub segment_ids: Vec<i64>,
}

/// Counts for the status bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutboxSummary {
    /// Waiting to be sent or being sent.
    pub waiting: usize,
    /// Failed. Some retry by themselves; the rest need the user.
    pub failed: usize,
    /// The newest failure's message.
    pub latest_error: Option<String>,
}

/// Reads and writes worklogs.
pub trait WorklogRepo: Send + Sync {
    /// Creates the worklogs and links their segments to them, all in one transaction.
    ///
    /// If any segment is running, already posted or missing, nothing is written and
    /// [`StoreError::AlreadyPosted`] is returned. This is what stops the same time being
    /// posted twice, whatever the UI does.
    fn snapshot(&self, snapshots: &[Snapshot], now: DateTime<Utc>) -> Result<(), StoreError>;

    /// Takes the next worklog that's due and marks it as sending, counting the attempt.
    /// Due means pending, or failed with a retry time that has passed.
    fn claim_next_due(&self, now: DateTime<Utc>) -> Result<Option<Worklog>, StoreError>;

    /// Records a successful post.
    fn mark_posted(
        &self,
        id: &WorklogId,
        jira_worklog_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError>;

    /// Records a failed attempt. `retry_at` is when to try again by itself, or `None` to wait
    /// for the user.
    fn mark_failed(
        &self,
        id: &WorklogId,
        error: &str,
        retry_at: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError>;

    /// Puts worklogs left as sending (the app stopped mid-send) back in the queue. Their
    /// attempt count is kept, so Jira is checked before they're sent again.
    fn requeue_interrupted(&self) -> Result<usize, StoreError>;

    /// Makes every failed worklog due now.
    fn retry_failed(&self, now: DateTime<Utc>) -> Result<usize, StoreError>;

    /// Worklogs that started in `from..to`, in any state.
    fn started_between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Worklog>, StoreError>;

    /// Counts for the status bar.
    fn summary(&self) -> Result<OutboxSummary, StoreError>;

    /// The earliest time a failed worklog is due to retry by itself.
    fn next_retry_at(&self) -> Result<Option<DateTime<Utc>>, StoreError>;

    /// Whether a local worklog already records this Jira worklog as its own.
    fn has_jira_worklog(&self, jira_worklog_id: &str) -> Result<bool, StoreError>;
}

/// [`WorklogRepo`] on the `worklog` and `segment` tables.
pub struct SqliteWorklogRepo {
    db: Database,
}

impl SqliteWorklogRepo {
    /// Uses the shared database.
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

const COLUMNS: &str = "w.id, w.issue_key, w.started_utc, w.tz_offset_seconds, w.seconds, \
     w.comment, w.adjust_estimate, w.estimate_seconds, w.state, w.jira_worklog_id, w.error, \
     w.attempts, w.next_attempt_at";

impl WorklogRepo for SqliteWorklogRepo {
    fn snapshot(&self, snapshots: &[Snapshot], now: DateTime<Utc>) -> Result<(), StoreError> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        for snapshot in snapshots {
            insert_worklog(&tx, &snapshot.worklog, now)?;
            for segment_id in &snapshot.segment_ids {
                let claimed = tx.execute(
                    "update segment set worklog_id = ?2
                     where id = ?1 and worklog_id is null and end_utc is not null",
                    params![segment_id, snapshot.worklog.id.as_str()],
                )?;
                if claimed != 1 {
                    // Dropping the transaction rolls back every insert and update above.
                    return Err(StoreError::AlreadyPosted);
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn claim_next_due(&self, now: DateTime<Utc>) -> Result<Option<Worklog>, StoreError> {
        let mut conn = self.db.lock();
        loop {
            let tx = conn.transaction()?;
            let Some(id) = next_due_id(&tx, now)? else {
                return Ok(None);
            };
            tx.execute(
                "update worklog set state = 'sending', attempts = attempts + 1, error = null
                 where id = ?1",
                params![id],
            )?;
            match by_id(&tx, &id) {
                Ok(worklog) => {
                    tx.commit()?;
                    return Ok(Some(worklog));
                }
                // An unreadable row must not hold up the queue behind it.
                Err(StoreError::Corrupt(what)) => {
                    set_aside(&tx, &id, &what)?;
                    tx.commit()?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn mark_posted(
        &self,
        id: &WorklogId,
        jira_worklog_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        self.db.lock().execute(
            "update worklog set state = 'posted', jira_worklog_id = ?2, posted_at = ?3,
                                error = null, next_attempt_at = null
             where id = ?1",
            params![id.as_str(), jira_worklog_id, to_db(now)],
        )?;
        Ok(())
    }

    fn mark_failed(
        &self,
        id: &WorklogId,
        error: &str,
        retry_at: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        self.db.lock().execute(
            "update worklog set state = 'failed', error = ?2, next_attempt_at = ?3 where id = ?1",
            params![id.as_str(), error, retry_at.map(to_db)],
        )?;
        Ok(())
    }

    fn requeue_interrupted(&self) -> Result<usize, StoreError> {
        Ok(self.db.lock().execute(
            "update worklog set state = 'pending' where state = 'sending'",
            [],
        )?)
    }

    fn retry_failed(&self, now: DateTime<Utc>) -> Result<usize, StoreError> {
        Ok(self.db.lock().execute(
            "update worklog set next_attempt_at = ?1 where state = 'failed'",
            params![to_db(now)],
        )?)
    }

    fn started_between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Worklog>, StoreError> {
        let conn = self.db.lock();
        let mut statement = conn.prepare(&format!(
            "select {COLUMNS} from worklog w
             where w.started_utc >= ?1 and w.started_utc < ?2
             order by w.started_utc"
        ))?;
        let rows = statement.query_map(params![to_db(from), to_db(to)], read_worklog)?;
        rows.map(|row| row?).collect()
    }

    fn summary(&self) -> Result<OutboxSummary, StoreError> {
        let conn = self.db.lock();
        let (waiting, failed): (i64, i64) = conn.query_row(
            "select
                 coalesce(sum(case when w.state in ('pending', 'sending') then 1 else 0 end), 0),
                 coalesce(sum(case when w.state = 'failed' then 1 else 0 end), 0)
             from worklog w",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let latest_error: Option<String> = conn
            .query_row(
                "select w.error from worklog w
                 where w.state = 'failed' and w.error is not null
                 order by w.created_at desc
                 limit 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(OutboxSummary {
            waiting: usize::try_from(waiting).unwrap_or(0),
            failed: usize::try_from(failed).unwrap_or(0),
            latest_error,
        })
    }

    fn next_retry_at(&self) -> Result<Option<DateTime<Utc>>, StoreError> {
        let next: Option<String> = self.db.lock().query_row(
            "select min(w.next_attempt_at) from worklog w where w.state = 'failed'",
            [],
            |row| row.get(0),
        )?;
        next.as_deref().map(from_db).transpose()
    }

    fn has_jira_worklog(&self, jira_worklog_id: &str) -> Result<bool, StoreError> {
        Ok(self.db.lock().query_row(
            "select exists(select 1 from worklog w where w.jira_worklog_id = ?1)",
            params![jira_worklog_id],
            |row| row.get(0),
        )?)
    }
}

fn insert_worklog(
    conn: &Connection,
    worklog: &NewWorklog,
    now: DateTime<Utc>,
) -> Result<(), StoreError> {
    conn.execute(
        "insert into worklog (id, issue_key, started_utc, tz_offset_seconds, seconds, comment,
                              adjust_estimate, estimate_seconds, state, created_at)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9)",
        params![
            worklog.id.as_str(),
            worklog.issue_key.as_str(),
            to_db(worklog.started),
            worklog.tz_offset_seconds,
            worklog.seconds,
            worklog.comment,
            worklog.estimate.mode(),
            worklog.estimate.seconds(),
            to_db(now),
        ],
    )?;
    Ok(())
}

/// The oldest worklog that's due to be sent.
fn next_due_id(conn: &Connection, now: DateTime<Utc>) -> Result<Option<String>, StoreError> {
    Ok(conn
        .query_row(
            "select w.id from worklog w
             where w.state = 'pending'
                or (w.state = 'failed' and w.next_attempt_at is not null
                    and w.next_attempt_at <= ?1)
             order by w.created_at, w.id
             limit 1",
            params![to_db(now)],
            |row| row.get(0),
        )
        .optional()?)
}

/// Marks an unreadable worklog failed, waiting for the user, with a message saying why.
fn set_aside(conn: &Connection, id: &str, what: &str) -> Result<(), StoreError> {
    conn.execute(
        "update worklog set state = 'failed', next_attempt_at = null, error = ?2
         where id = ?1",
        params![
            id,
            format!("This entry is damaged and can't be sent ({what}).")
        ],
    )?;
    Ok(())
}

fn by_id(conn: &Connection, id: &str) -> Result<Worklog, StoreError> {
    conn.query_row(
        &format!("select {COLUMNS} from worklog w where w.id = ?1"),
        params![id],
        read_worklog,
    )?
}

/// The raw columns of a worklog row, before they're checked.
struct WorklogRow {
    id: String,
    issue_key: String,
    started: String,
    tz_offset_seconds: i32,
    seconds: i64,
    comment: String,
    adjust_estimate: String,
    estimate_seconds: Option<i64>,
    state: String,
    jira_worklog_id: Option<String>,
    error: Option<String>,
    attempts: i64,
    next_attempt_at: Option<String>,
}

/// Maps a row selected with [`COLUMNS`]. The outer `Result` is rusqlite's; the inner one
/// reports stored text that can't be read back.
fn read_worklog(row: &Row<'_>) -> rusqlite::Result<Result<Worklog, StoreError>> {
    let raw = WorklogRow {
        id: row.get(0)?,
        issue_key: row.get(1)?,
        started: row.get(2)?,
        tz_offset_seconds: row.get(3)?,
        seconds: row.get(4)?,
        comment: row.get(5)?,
        adjust_estimate: row.get(6)?,
        estimate_seconds: row.get(7)?,
        state: row.get(8)?,
        jira_worklog_id: row.get(9)?,
        error: row.get(10)?,
        attempts: row.get(11)?,
        next_attempt_at: row.get(12)?,
    };
    Ok(build_worklog(raw))
}

fn build_worklog(raw: WorklogRow) -> Result<Worklog, StoreError> {
    let issue_key = IssueKey::parse(&raw.issue_key)
        .ok_or_else(|| StoreError::Corrupt(format!("issue key {:?}", raw.issue_key)))?;
    let state = WorklogState::parse(&raw.state)
        .ok_or_else(|| StoreError::Corrupt(format!("worklog state {:?}", raw.state)))?;
    Ok(Worklog {
        content: NewWorklog {
            id: WorklogId::from_stored(raw.id),
            issue_key,
            started: from_db(&raw.started)?,
            tz_offset_seconds: raw.tz_offset_seconds,
            seconds: raw.seconds,
            comment: raw.comment,
            estimate: EstimateAdjustment::from_stored(&raw.adjust_estimate, raw.estimate_seconds),
        },
        state,
        jira_worklog_id: raw.jira_worklog_id,
        error: raw.error,
        attempts: raw.attempts,
        next_attempt_at: raw.next_attempt_at.as_deref().map(from_db).transpose()?,
    })
}
