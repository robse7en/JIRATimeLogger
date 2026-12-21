//! Thin glue between the UI and the services: read the UI, call a service on the runtime, and
//! map the result back onto the UI. No business logic lives here.
//!
//! Database calls are quick but still I/O, so they run on the runtime's blocking pool; results
//! come back to the UI thread through `upgrade_in_event_loop`.

mod add_issue;
mod board;
mod connection;
mod edit_time;
mod log_time;
mod log_time_summary;
mod recovery;
mod row_actions;
mod suggest;
mod tray;

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jtl_core::connection::ConnectionService;
use jtl_core::time::Clock;
use jtl_core::tracking::entries::EntryService;
use jtl_core::tracking::outbox::Outbox;
use jtl_core::tracking::posting::PostService;
use jtl_core::tracking::tasks::TaskService;
use jtl_core::tracking::timer::{Interruption, TimerService};
use jtl_platform::UrlOpener;
use slint::{ComponentHandle, Weak};
use tokio::runtime::Handle;

use crate::ui::{AppTray, AppWindow};

/// How often the running app records that it's alive, for crash recovery.
const HEARTBEAT: Duration = Duration::from_secs(30);

/// What the UI callbacks need.
pub struct Services {
    /// Saves and tests the Jira connection.
    pub connection: Arc<ConnectionService>,
    /// The task list, adding and hiding issues.
    pub tasks: Arc<TaskService>,
    /// Starts and stops timers.
    pub timers: Arc<TimerService>,
    /// Turns time into queued worklogs.
    pub posting: Arc<PostService>,
    /// Edits unposted entries.
    pub entries: Arc<EntryService>,
    /// Sends queued worklogs to Jira.
    pub outbox: Arc<Outbox>,
    /// Opens links in the browser.
    pub urls: Arc<dyn UrlOpener>,
    /// The current time.
    pub clock: Arc<dyn Clock>,
    /// The background runtime that all I/O runs on.
    pub runtime: Handle,
}

/// The services, the UI handles, and the little state the glue keeps between callbacks.
pub struct Context {
    services: Services,
    window: Weak<AppWindow>,
    tray: Weak<AppTray>,
    board: Mutex<Option<board::Snapshot>>,
    log_time: Mutex<log_time::Draft>,
    edit_time: Mutex<edit_time::Draft>,
    interruption: Mutex<Option<Interruption>>,
    /// The current round of add-issue suggestions; a reply from an older round is dropped.
    suggest_round: AtomicU64,
}

impl Context {
    /// True while the crash prompt waits for an answer. Timer actions wait too, so nothing
    /// changes the interrupted timers behind the user's back.
    pub fn recovery_pending(&self) -> bool {
        lock(&self.interruption).is_some()
    }

    /// Runs `work` (database calls) on the blocking pool, then `apply` on the UI thread.
    fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Context) -> T + Send + 'static,
        apply: impl FnOnce(&Arc<Context>, &AppWindow, T) + Send + 'static,
    ) {
        let ctx = self.clone();
        self.services.runtime.spawn_blocking(move || {
            let value = work(&ctx);
            let weak = ctx.window.clone();
            let _ = weak.upgrade_in_event_loop(move |window| apply(&ctx, &window, value));
        });
    }
}

/// Locks a mutex, carrying on if a panicking thread left it poisoned: the data is plain state
/// that's replaced wholesale, so it's never half-updated.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wires the window and tray to the services, loads the settings and the task list, and asks
/// about timers a crash left running.
pub fn attach(
    window: &AppWindow,
    tray: &AppTray,
    services: Services,
    interruption: Option<Interruption>,
) -> Arc<Context> {
    let ctx = Arc::new(Context {
        services,
        window: window.as_weak(),
        tray: tray.as_weak(),
        board: Mutex::new(None),
        log_time: Mutex::new(log_time::Draft::default()),
        edit_time: Mutex::new(edit_time::Draft::default()),
        interruption: Mutex::new(None),
        suggest_round: AtomicU64::new(0),
    });
    connection::attach(window, &ctx);
    board::attach(window, &ctx);
    row_actions::attach(window, &ctx);
    edit_time::attach(window, &ctx);
    add_issue::attach(window, &ctx);
    suggest::attach(window, &ctx);
    log_time::attach(window, &ctx);
    recovery::attach(window, &ctx, interruption);
    tray::attach(tray, &ctx);
    board::refresh(&ctx);
    ctx
}

/// Starts the outbox, and the heartbeat unless the crash prompt is still waiting for an answer.
pub fn start_background(ctx: &Arc<Context>) {
    if !ctx.recovery_pending() {
        start_heartbeat(ctx);
    }
    let outbox = ctx.services.outbox.clone();
    let ctx = ctx.clone();
    ctx.services
        .runtime
        .clone()
        .spawn(outbox.run(move || board::refresh(&ctx)));
}

/// Records every 30 s that the app is alive. Starts only once the crash prompt is answered: a
/// heartbeat before that would move the last-seen time past the gap, and a later "stop when
/// last seen" would count the downtime.
fn start_heartbeat(ctx: &Arc<Context>) {
    let timers = ctx.services.timers.clone();
    ctx.services.runtime.spawn(async move {
        let mut interval = tokio::time::interval(HEARTBEAT);
        loop {
            interval.tick().await;
            let timers = timers.clone();
            // A missed heartbeat only makes crash recovery offer an earlier stop time.
            let _ = tokio::task::spawn_blocking(move || timers.heartbeat()).await;
        }
    });
}

/// Updates the running clocks every second. Keep the returned timer alive.
pub fn start_ticking(ctx: &Arc<Context>) -> slint::Timer {
    board::start_ticking(ctx)
}

/// While the crash prompt is open, shows it instead of acting (for the tray menu, which works
/// behind it). Returns true if the prompt is open.
fn show_recovery(ctx: &Context) -> bool {
    if !ctx.recovery_pending() {
        return false;
    }
    if let Some(window) = ctx.window.upgrade() {
        show_window(&window);
    }
    true
}

/// Shows the main window and brings it back from the taskbar.
pub fn show_window(window: &AppWindow) {
    let _ = window.show();
    window.window().set_minimized(false);
}
