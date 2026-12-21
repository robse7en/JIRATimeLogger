//! JIRA Time Logger: builds the services, starts the background runtime and runs the UI.
// Release builds are GUI apps with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use jtl_core::connection::ConnectionService;
use jtl_core::jira::{JiraClientConfig, ReqwestJiraClient};
use jtl_core::store::{
    Database, SqliteSegmentRepo, SqliteSettingsRepo, SqliteTaskRepo, SqliteWorklogRepo,
    open_database,
};
use jtl_core::time::{Clock, SystemClock};
use jtl_core::tracking::entries::EntryService;
use jtl_core::tracking::outbox::Outbox;
use jtl_core::tracking::posting::PostService;
use jtl_core::tracking::tasks::{TaskService, TaskServiceDeps};
use jtl_core::tracking::timer::TimerService;
use jtl_platform::{
    Claim, KeyringSecretStore, LocalSocketInstance, SingleInstance, SystemUrlOpener,
};
use slint::ComponentHandle;

/// The Rust code Slint generates from `ui/*.slint`.
mod ui {
    // Generated code: the workspace's strict lints are for code we write.
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::todo)]
    slint::include_modules!();
}

use ui::{AppTray, AppWindow};

/// The app's name, used for the data folder and the credential store service name.
const APP_NAME: &str = "JIRA Time Logger";
/// Names the single-instance socket.
const APP_ID: &str = "jira-time-logger";
/// The credential store account that holds the Jira API token.
const TOKEN_ACCOUNT: &str = "jira-api-token";
/// Names a separate profile: its own data, token and running copy, for trying the app against
/// a test site without touching your real setup (`JTL_PROFILE=test`).
const PROFILE_VARIABLE: &str = "JTL_PROFILE";

fn main() -> anyhow::Result<()> {
    let profile = profile();
    let window = AppWindow::new()?;
    if !claim_single_instance(&window, profile.as_deref()) {
        return Ok(());
    }

    // Slint's event loop owns this thread; all I/O runs on the runtime's worker threads.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("jtl-worker")
        .build()
        .context("starting the background runtime")?;

    let database =
        open_database(&database_path(profile.as_deref())?).context("opening the local database")?;
    let services = build_services(database, profile.as_deref(), runtime.handle().clone())?;
    let timers = services.timers.clone();
    // Read before the first heartbeat, which would overwrite the last run's.
    let interruption = timers
        .interrupted()
        .context("checking for interrupted timers")?;

    let tray = AppTray::new()?;
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
    let ctx = bridge::attach(&window, &tray, services, interruption);
    bridge::start_background(&ctx);
    let _ticker = bridge::start_ticking(&ctx);

    window.show()?;
    // Closing the window hides it to the tray; the loop runs until Quit.
    slint::run_event_loop_until_quit()?;

    // Quit stops every timer, so a timer still running at the next start means a crash. If the
    // crash prompt was never answered, its timers stay open and it's asked again next time.
    if !ctx.recovery_pending() {
        timers.stop_all().context("stopping timers")?;
    }
    Ok(())
}

/// Becomes the only running copy, or asks the running copy to show itself and returns false.
/// If the check itself fails, the app runs anyway: a second copy is better than none.
fn claim_single_instance(window: &AppWindow, profile: Option<&str>) -> bool {
    let weak = window.as_weak();
    let on_activate = Box::new(move || {
        let _ = weak.upgrade_in_event_loop(|window| bridge::show_window(&window));
    });
    let id = profile.map_or_else(|| APP_ID.to_owned(), |p| format!("{APP_ID}-{p}"));
    !matches!(
        LocalSocketInstance::new(&id).claim(on_activate),
        Ok(Claim::AlreadyRunning)
    )
}

fn build_services(
    database: Database,
    profile: Option<&str>,
    runtime: tokio::runtime::Handle,
) -> anyhow::Result<bridge::Services> {
    let secret_service =
        profile.map_or_else(|| APP_NAME.to_owned(), |p| format!("{APP_NAME} ({p})"));
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let settings = Arc::new(SqliteSettingsRepo::new(database.clone()));
    let tasks = Arc::new(SqliteTaskRepo::new(database.clone()));
    let segments = Arc::new(SqliteSegmentRepo::new(database.clone()));
    let worklogs = Arc::new(SqliteWorklogRepo::new(database));
    let jira = Arc::new(ReqwestJiraClient::new(JiraClientConfig::default())?);
    let connection = Arc::new(ConnectionService::new(
        settings.clone(),
        Arc::new(KeyringSecretStore::new(&secret_service, TOKEN_ACCOUNT)),
        jira.clone(),
    ));
    Ok(bridge::Services {
        tasks: Arc::new(TaskService::new(TaskServiceDeps {
            tasks: tasks.clone(),
            segments: segments.clone(),
            worklogs: worklogs.clone(),
            issues: jira.clone(),
            sessions: connection.clone(),
            clock: clock.clone(),
        })),
        timers: Arc::new(TimerService::new(
            segments.clone(),
            tasks,
            settings,
            clock.clone(),
        )),
        entries: Arc::new(EntryService::new(segments.clone())),
        posting: Arc::new(PostService::new(segments, worklogs.clone(), clock.clone())),
        outbox: Arc::new(Outbox::new(
            worklogs,
            jira,
            connection.clone(),
            clock.clone(),
        )),
        connection,
        urls: Arc::new(SystemUrlOpener),
        clock,
        runtime,
    })
}

/// `%LOCALAPPDATA%\JIRA Time Logger\data\jira-time-logger.db` on Windows; the platform's
/// equivalent elsewhere. Local rather than roaming: SQLite files don't belong in roaming profiles.
/// A profile's database sits in `profiles\<name>` below that folder.
fn database_path(profile: Option<&str>) -> anyhow::Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", APP_NAME)
        .context("finding the folder for app data")?;
    let mut dir = dirs.data_local_dir().to_path_buf();
    if let Some(profile) = profile {
        dir = dir.join("profiles").join(profile);
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir.join("jira-time-logger.db"))
}

/// The profile named by `JTL_PROFILE`: letters, digits and dashes only, since it becomes part
/// of a folder, a pipe and a credential name.
fn profile() -> Option<String> {
    std::env::var(PROFILE_VARIABLE)
        .ok()
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}
