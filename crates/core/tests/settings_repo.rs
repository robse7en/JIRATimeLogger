//! The settings repository against a real SQLite file with the real migrations.
// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use jtl_core::store::{SettingsRepo, SqliteSettingsRepo, migrations, open_database};

#[test]
fn the_migrations_are_valid() {
    migrations().validate().unwrap();
}

#[test]
fn settings_survive_closing_and_reopening_the_database() {
    // Settings must persist across app restarts.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jtl.db");
    {
        let repo = SqliteSettingsRepo::new(open_database(&path).unwrap());
        repo.set_many(&[("jira.email", "sam@example.com")]).unwrap();
    }

    let repo = SqliteSettingsRepo::new(open_database(&path).unwrap());

    assert_eq!(
        repo.get("jira.email").unwrap().as_deref(),
        Some("sam@example.com")
    );
}

#[test]
fn setting_a_key_again_replaces_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteSettingsRepo::new(open_database(&dir.path().join("jtl.db")).unwrap());

    repo.set_many(&[("jira.email", "old@example.com")]).unwrap();
    repo.set_many(&[("jira.email", "new@example.com")]).unwrap();

    assert_eq!(
        repo.get("jira.email").unwrap().as_deref(),
        Some("new@example.com")
    );
}

#[test]
fn a_key_that_was_never_set_reads_as_none() {
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteSettingsRepo::new(open_database(&dir.path().join("jtl.db")).unwrap());

    assert_eq!(repo.get("jira.site_url").unwrap(), None);
}
