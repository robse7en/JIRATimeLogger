//! Opening the database, applying migrations, and the shared connection handle.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::Connection;
use rusqlite_migration::{M, Migrations};
use thiserror::Error;

/// What went wrong with the local database.
#[derive(Debug, Error)]
pub enum StoreError {
    /// A query or the connection failed.
    #[error("Couldn't read or write the local database ({0}).")]
    Database(#[from] rusqlite::Error),
    /// The schema couldn't be brought up to date.
    #[error(
        "Couldn't update the local database to this version of the app ({0}). \
         If you downgraded the app, install the newer version again."
    )]
    Migration(#[from] rusqlite_migration::Error),
    /// A stored value couldn't be read back, which means the file was changed outside the app.
    #[error("The local database has a value this app can't read ({0}).")]
    Corrupt(String),
    /// Some of the time was already posted, or is still being timed, so nothing was posted.
    #[error("Some of this time was already posted or is still running. Nothing was posted twice.")]
    AlreadyPosted,
}

/// Every schema migration, oldest first. Append only: never edit or reorder an existing entry.
pub fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(include_str!("migrations/0001_setting.sql")),
        M::up(include_str!("migrations/0002_time_tracking.sql")),
    ])
}

/// Opens (creating if needed) the database at `path` and applies any pending migrations.
pub fn open_database(path: &Path) -> Result<Database, StoreError> {
    let mut conn = Connection::open(path)?;
    // WAL keeps reads fast while a write is in progress; foreign keys are off by default in SQLite.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrations().to_latest(&mut conn)?;
    Ok(Database {
        conn: Arc::new(Mutex::new(conn)),
    })
}

/// One connection shared by every repository. Cloning shares the same connection.
///
/// A single connection behind a mutex keeps writes serialised, which is all a single-user
/// desktop app needs, and lets a repository run a multi-table transaction safely.
#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    /// Locks the connection for one unit of work.
    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock can't leave SQLite half-written (each write is a
        // statement or a transaction), so a poisoned lock is safe to keep using.
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Instants are stored as RFC 3339 UTC text with whole seconds (`2026-12-21T09:00:00Z`).
/// Every value has the same width, so text order is time order.
pub(crate) fn to_db(instant: DateTime<Utc>) -> String {
    instant.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Reads an instant written by [`to_db`].
pub(crate) fn from_db(text: &str) -> Result<DateTime<Utc>, StoreError> {
    DateTime::parse_from_rfc3339(text)
        .map(|instant| instant.with_timezone(&Utc))
        .map_err(|_| StoreError::Corrupt(format!("time {text:?}")))
}
