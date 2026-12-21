//! JIRA Time Logger: builds the services, starts the background runtime and runs the UI.
// Release builds are GUI apps with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use jtl_core::connection::ConnectionService;
use jtl_core::jira::{JiraClientConfig, ReqwestJiraClient};
use jtl_core::store::{SqliteSettingsRepo, open_database};
use jtl_platform::{KeyringSecretStore, SystemUrlOpener};
use slint::ComponentHandle;

/// The Rust code Slint generates from `ui/*.slint`.
mod ui {
    // Generated code: the workspace's strict lints are for code we write.
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::todo)]
    slint::include_modules!();
}

use ui::AppWindow;

/// The app's name, used for the data folder and the credential store service name.
const APP_NAME: &str = "JIRA Time Logger";
/// The credential store account that holds the Jira API token.
const TOKEN_ACCOUNT: &str = "jira-api-token";

fn main() -> anyhow::Result<()> {
    // Slint's event loop owns this thread; all I/O runs on the runtime's worker threads.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("jtl-worker")
        .build()
        .context("starting the background runtime")?;

    let database = open_database(&database_path()?).context("opening the local database")?;
    let connection = Arc::new(ConnectionService::new(
        Arc::new(SqliteSettingsRepo::new(database)),
        Arc::new(KeyringSecretStore::new(APP_NAME, TOKEN_ACCOUNT)),
        Arc::new(ReqwestJiraClient::new(JiraClientConfig::default())?),
    ));

    let window = AppWindow::new()?;
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
    bridge::attach(
        &window,
        bridge::Services {
            connection,
            urls: Arc::new(SystemUrlOpener),
            runtime: runtime.handle().clone(),
        },
    );
    window.run()?;
    Ok(())
}

/// `%LOCALAPPDATA%\JIRA Time Logger\data\jira-time-logger.db` on Windows; the platform's
/// equivalent elsewhere. Local rather than roaming: SQLite files don't belong in roaming profiles.
fn database_path() -> anyhow::Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", APP_NAME)
        .context("finding the folder for app data")?;
    let dir = dirs.data_local_dir();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir.join("jira-time-logger.db"))
}
