//! Opening the database and applying migrations.

use std::path::Path;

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
}

/// Every schema migration, oldest first. Append only: never edit or reorder an existing entry.
pub fn migrations() -> Migrations<'static> {
    Migrations::new(vec![M::up(include_str!("migrations/0001_setting.sql"))])
}

/// Opens (creating if needed) the database at `path` and applies any pending migrations.
pub fn open_database(path: &Path) -> Result<Connection, StoreError> {
    let mut conn = Connection::open(path)?;
    // WAL keeps reads fast while a write is in progress; foreign keys are off by default in SQLite.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrations().to_latest(&mut conn)?;
    Ok(conn)
}
