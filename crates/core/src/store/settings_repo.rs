//! Key/value settings.

use rusqlite::{OptionalExtension, params};

use super::StoreError;
use super::db::Database;

/// Reads and writes settings by key.
pub trait SettingsRepo: Send + Sync {
    /// Returns the value for `key`, or `None` if it was never set.
    fn get(&self, key: &str) -> Result<Option<String>, StoreError>;

    /// Sets several values in one transaction, so a failure leaves none of them changed.
    fn set_many(&self, entries: &[(&str, &str)]) -> Result<(), StoreError>;
}

/// [`SettingsRepo`] on the `setting` table.
pub struct SqliteSettingsRepo {
    db: Database,
}

impl SqliteSettingsRepo {
    /// Uses the shared database.
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

impl SettingsRepo for SqliteSettingsRepo {
    fn get(&self, key: &str) -> Result<Option<String>, StoreError> {
        let conn = self.db.lock();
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
        let mut conn = self.db.lock();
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
