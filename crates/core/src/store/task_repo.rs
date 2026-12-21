//! Issues on the task list.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};

use super::StoreError;
use super::db::{Database, to_db};
use crate::issue_key::IssueKey;
use crate::tracking::model::{StatusCategory, Task};

/// Reads and writes the task list.
pub trait TaskRepo: Send + Sync {
    /// Adds the task, or refreshes its details if it's already there. Either way it's shown
    /// again if it was hidden.
    fn upsert(&self, task: &Task, now: DateTime<Utc>) -> Result<(), StoreError>;

    /// The task with this key, hidden or not.
    fn get(&self, key: &IssueKey) -> Result<Option<Task>, StoreError>;

    /// Visible tasks, oldest first.
    fn list_visible(&self) -> Result<Vec<Task>, StoreError>;

    /// Hides or shows a task. Its time is kept either way.
    fn set_hidden(&self, key: &IssueKey, hidden: bool) -> Result<(), StoreError>;

    /// Records that a timer was started on the task, for the tray's recent list.
    fn touch_used(&self, key: &IssueKey, at: DateTime<Utc>) -> Result<(), StoreError>;

    /// Visible tasks most recently used first, at most `limit`.
    fn recent(&self, limit: usize) -> Result<Vec<Task>, StoreError>;
}

/// [`TaskRepo`] on the `task` table.
pub struct SqliteTaskRepo {
    db: Database,
}

impl SqliteTaskRepo {
    /// Uses the shared database.
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

const COLUMNS: &str =
    "t.issue_key, t.summary, t.status, t.status_category, t.project, t.issue_type";

impl TaskRepo for SqliteTaskRepo {
    fn upsert(&self, task: &Task, now: DateTime<Utc>) -> Result<(), StoreError> {
        self.db.lock().execute(
            "insert into task (issue_key, summary, status, status_category, project, issue_type,
                               source, created_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, 'manual', ?7)
             on conflict (issue_key) do update set
                 summary = excluded.summary,
                 status = excluded.status,
                 status_category = excluded.status_category,
                 project = excluded.project,
                 issue_type = excluded.issue_type,
                 hidden = 0",
            params![
                task.key.as_str(),
                task.summary,
                task.status,
                task.status_category.as_str(),
                task.project,
                task.issue_type,
                to_db(now),
            ],
        )?;
        Ok(())
    }

    fn get(&self, key: &IssueKey) -> Result<Option<Task>, StoreError> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                &format!("select {COLUMNS} from task t where t.issue_key = ?1"),
                params![key.as_str()],
                read_task,
            )
            .optional()?;
        row.transpose()
    }

    fn list_visible(&self) -> Result<Vec<Task>, StoreError> {
        let conn = self.db.lock();
        let mut statement = conn.prepare(&format!(
            "select {COLUMNS} from task t where t.hidden = 0 order by t.created_at, t.issue_key"
        ))?;
        let rows = statement.query_map([], read_task)?;
        rows.map(|row| row?).collect()
    }

    fn set_hidden(&self, key: &IssueKey, hidden: bool) -> Result<(), StoreError> {
        self.db.lock().execute(
            "update task set hidden = ?2 where issue_key = ?1",
            params![key.as_str(), hidden],
        )?;
        Ok(())
    }

    fn touch_used(&self, key: &IssueKey, at: DateTime<Utc>) -> Result<(), StoreError> {
        self.db.lock().execute(
            "update task set last_used_at = ?2 where issue_key = ?1",
            params![key.as_str(), to_db(at)],
        )?;
        Ok(())
    }

    fn recent(&self, limit: usize) -> Result<Vec<Task>, StoreError> {
        let conn = self.db.lock();
        let mut statement = conn.prepare(&format!(
            "select {COLUMNS} from task t
             where t.hidden = 0 and t.last_used_at is not null
             order by t.last_used_at desc
             limit ?1"
        ))?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = statement.query_map(params![limit], read_task)?;
        rows.map(|row| row?).collect()
    }
}

/// Maps a row selected with [`COLUMNS`]. The outer `Result` is rusqlite's; the inner one
/// reports a stored key that isn't a valid key.
fn read_task(row: &Row<'_>) -> rusqlite::Result<Result<Task, StoreError>> {
    let key: String = row.get(0)?;
    let summary = row.get(1)?;
    let status = row.get(2)?;
    let category: String = row.get(3)?;
    let project = row.get(4)?;
    let issue_type = row.get(5)?;
    let Some(parsed) = IssueKey::parse(&key) else {
        return Ok(Err(StoreError::Corrupt(format!("issue key {key:?}"))));
    };
    Ok(Ok(Task {
        key: parsed,
        summary,
        status,
        status_category: StatusCategory::parse(&category),
        project,
        issue_type,
    }))
}
