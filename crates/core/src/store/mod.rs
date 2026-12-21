//! Local SQLite storage.

mod db;
mod settings_repo;

pub use db::{StoreError, migrations, open_database};
pub use settings_repo::{SettingsRepo, SqliteSettingsRepo};
