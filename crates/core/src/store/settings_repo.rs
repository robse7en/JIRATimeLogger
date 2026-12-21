//! Key/value settings.

use std::sync::{Mutex, PoisonError};

use rusqlite::{Connection, OptionalExtension, params};

use super::StoreError;

/// Reads and writes settings by key.
pub trait SettingsRepo: Send + Sync {
    /// Returns the value for `key`, or `None` if it was never set.
    fn get(&self, key: &str) -> Result<Option<String>, StoreError>;

    /// Sets several values in one transaction, so a failure leaves none of them changed.
    fn set_many(&self, entries: &[(&str, &str)]) -> Result<(), StoreError>;
}

/// [`SettingsRepo`] on the `setting` table.
pub struct SqliteSettingsRepo {
    // rusqlite's Connection isn't Sync; the mutex lets the repo be shared across threads.
    conn: Mutex<Connection>,
}

impl SqliteSettingsRepo {
    /// Wraps a connection that has had the migrations applied.
    pub fn new(conn: Connection) -> Self {
        Self {
            conn: Mutex::new(conn),
        }
    }
}

impl SettingsRepo for SqliteSettingsRepo {
    fn get(&self, key: &str) -> Result<Option<String>, StoreError> {
        // A panic while holding the lock can't leave SQLite half-written (each write is a
        // transaction), so a poisoned lock is safe to keep using.
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let value = conn
            .query_row(
                "select s.value from setting s where s.key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value)
    }

    fn set_many(&self, entries: &[(&str, &str)]) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction()?;
        {
            let mut statement = tx.prepare(
                "insert into setting (key, value) values (?1, ?2)
                 on conflict (key) do update set value = excluded.value",
            )?;
            for (key, value) in entries {
                statement.execute(params![key, value])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
