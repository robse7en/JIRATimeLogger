//! Segments of tracked time.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::StoreError;
use super::db::{Database, from_db, to_db};
use crate::issue_key::IssueKey;
use crate::tracking::model::{Segment, SegmentChange, SegmentOrigin, WorklogId};

/// Reads and writes segments.
pub trait SegmentRepo: Send + Sync {
    /// Starts a running timer segment. Fails if the issue already has one running.
    fn start(&self, key: &IssueKey, at: DateTime<Utc>) -> Result<Segment, StoreError>;

    /// Ends the issue's running segment at `at` (or at its start, if `at` is earlier).
    /// Returns the ended segment, or `None` if nothing was running.
    fn stop(&self, key: &IssueKey, at: DateTime<Utc>) -> Result<Option<Segment>, StoreError>;

    /// Ends one segment at `end`, used when recovering from a crash.
    fn end_segment(&self, id: i64, end: DateTime<Utc>) -> Result<(), StoreError>;

    /// Deletes an unposted segment.
    fn delete_unposted(&self, id: i64) -> Result<(), StoreError>;

    /// Every running segment, oldest first.
    fn running(&self) -> Result<Vec<Segment>, StoreError>;

    /// Records a finished stretch of time, such as a manual entry.
    fn add_closed(
        &self,
        key: &IssueKey,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        origin: SegmentOrigin,
    ) -> Result<Segment, StoreError>;

    /// Splits a finished, unposted segment in two at `at`, so each part can be posted on its
    /// own day. Returns the ID of the new, later part, or `None` (changing nothing) if `at`
    /// isn't strictly inside a finished, unposted segment.
    fn split_at(&self, id: i64, at: DateTime<Utc>) -> Result<Option<i64>, StoreError>;

    /// Moves or deletes finished, unposted segments, all in one transaction. If any of them
    /// was posted, is running or is gone, nothing changes and [`StoreError::AlreadyPosted`] is
    /// returned.
    fn change_unposted(&self, changes: &[SegmentChange]) -> Result<(), StoreError>;

    /// Every unposted segment (running ones included), oldest first.
    fn unposted(&self) -> Result<Vec<Segment>, StoreError>;

    /// The issue's unposted segments (running ones included), oldest first.
    fn unposted_for(&self, key: &IssueKey) -> Result<Vec<Segment>, StoreError>;
}

/// [`SegmentRepo`] on the `segment` table.
pub struct SqliteSegmentRepo {
    db: Database,
}

impl SqliteSegmentRepo {
    /// Uses the shared database.
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

const COLUMNS: &str = "s.id, s.issue_key, s.start_utc, s.end_utc, s.origin, s.worklog_id";

impl SegmentRepo for SqliteSegmentRepo {
    fn start(&self, key: &IssueKey, at: DateTime<Utc>) -> Result<Segment, StoreError> {
        let conn = self.db.lock();
        conn.execute(
            "insert into segment (issue_key, start_utc, origin) values (?1, ?2, 'timer')",
            params![key.as_str(), to_db(at)],
        )?;
        by_id(&conn, conn.last_insert_rowid())
    }

    fn stop(&self, key: &IssueKey, at: DateTime<Utc>) -> Result<Option<Segment>, StoreError> {
        let conn = self.db.lock();
        let id: Option<i64> = conn
            .query_row(
                "select s.id from segment s where s.issue_key = ?1 and s.end_utc is null",
                params![key.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        // max() keeps end >= start even if the clock went backwards.
        conn.execute(
            "update segment set end_utc = max(start_utc, ?2) where id = ?1",
            params![id, to_db(at)],
        )?;
        by_id(&conn, id).map(Some)
    }

    fn end_segment(&self, id: i64, end: DateTime<Utc>) -> Result<(), StoreError> {
        self.db.lock().execute(
            "update segment set end_utc = max(start_utc, ?2) where id = ?1 and end_utc is null",
            params![id, to_db(end)],
        )?;
        Ok(())
    }

    fn delete_unposted(&self, id: i64) -> Result<(), StoreError> {
        self.db.lock().execute(
            "delete from segment where id = ?1 and worklog_id is null",
            params![id],
        )?;
        Ok(())
    }

    fn running(&self) -> Result<Vec<Segment>, StoreError> {
        query(
            &self.db.lock(),
            &format!(
                "select {COLUMNS} from segment s where s.end_utc is null order by s.start_utc"
            ),
            [],
        )
    }

    fn add_closed(
        &self,
        key: &IssueKey,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        origin: SegmentOrigin,
    ) -> Result<Segment, StoreError> {
        let conn = self.db.lock();
        conn.execute(
            "insert into segment (issue_key, start_utc, end_utc, origin) values (?1, ?2, ?3, ?4)",
            params![
                key.as_str(),
                to_db(start),
                to_db(end.max(start)),
                origin.as_str()
            ],
        )?;
        by_id(&conn, conn.last_insert_rowid())
    }

    fn split_at(&self, id: i64, at: DateTime<Utc>) -> Result<Option<i64>, StoreError> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        let at = to_db(at);
        // Only a finished, unposted segment that `at` falls strictly inside is split.
        let changed = tx.execute(
            "insert into segment (issue_key, start_utc, end_utc, origin)
             select s.issue_key, ?2, s.end_utc, s.origin from segment s
             where s.id = ?1 and s.worklog_id is null and s.end_utc is not null
               and s.start_utc < ?2 and s.end_utc > ?2",
            params![id, at],
        )?;
        if changed != 1 {
            return Ok(None);
        }
        let new_id = tx.last_insert_rowid();
        tx.execute(
            "update segment set end_utc = ?2 where id = ?1",
            params![id, at],
        )?;
        tx.commit()?;
        Ok(Some(new_id))
    }

    fn change_unposted(&self, changes: &[SegmentChange]) -> Result<(), StoreError> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        for change in changes {
            // Only finished, unposted segments can change; anything else rolls the lot back.
            let changed = match change {
                SegmentChange::Move { id, start, end } => tx.execute(
                    "update segment set start_utc = ?2, end_utc = ?3
                     where id = ?1 and worklog_id is null and end_utc is not null",
                    params![id, to_db(*start), to_db((*end).max(*start))],
                )?,
                SegmentChange::Delete { id } => tx.execute(
                    "delete from segment
                     where id = ?1 and worklog_id is null and end_utc is not null",
                    params![id],
                )?,
            };
            if changed != 1 {
                return Err(StoreError::AlreadyPosted);
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn unposted(&self) -> Result<Vec<Segment>, StoreError> {
        query(
            &self.db.lock(),
            &format!(
                "select {COLUMNS} from segment s where s.worklog_id is null order by s.start_utc"
            ),
            [],
        )
    }

    fn unposted_for(&self, key: &IssueKey) -> Result<Vec<Segment>, StoreError> {
        query(
            &self.db.lock(),
            &format!(
                "select {COLUMNS} from segment s
                 where s.issue_key = ?1 and s.worklog_id is null
                 order by s.start_utc"
            ),
            params![key.as_str()],
        )
    }
}

fn by_id(conn: &Connection, id: i64) -> Result<Segment, StoreError> {
    conn.query_row(
        &format!("select {COLUMNS} from segment s where s.id = ?1"),
        params![id],
        read_segment,
    )?
}

fn query(
    conn: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
) -> Result<Vec<Segment>, StoreError> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map(parameters, read_segment)?;
    rows.map(|row| row?).collect()
}

/// Maps a row selected with [`COLUMNS`]. The outer `Result` is rusqlite's; the inner one
/// reports stored text that can't be read back.
fn read_segment(row: &Row<'_>) -> rusqlite::Result<Result<Segment, StoreError>> {
    let id: i64 = row.get(0)?;
    let key: String = row.get(1)?;
    let start: String = row.get(2)?;
    let end: Option<String> = row.get(3)?;
    let origin: String = row.get(4)?;
    let worklog_id: Option<String> = row.get(5)?;
    Ok(build_segment(
        id,
        &key,
        &start,
        end.as_deref(),
        &origin,
        worklog_id,
    ))
}

fn build_segment(
    id: i64,
    key: &str,
    start: &str,
    end: Option<&str>,
    origin: &str,
    worklog_id: Option<String>,
) -> Result<Segment, StoreError> {
    let issue_key =
        IssueKey::parse(key).ok_or_else(|| StoreError::Corrupt(format!("issue key {key:?}")))?;
    Ok(Segment {
        id,
        issue_key,
        start: from_db(start)?,
        end: end.map(from_db).transpose()?,
        origin: if origin == "manual" {
            SegmentOrigin::Manual
        } else {
            SegmentOrigin::Timer
        },
        worklog_id: worklog_id.map(WorklogId::from_stored),
    })
}
