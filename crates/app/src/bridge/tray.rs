//! The tray icon: its tooltip, recent issues and menu actions.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use jtl_core::time::format_clock;
use slint::{Model, ModelRc, VecModel};

use super::board::{Snapshot, toggle};
use super::{Context, log_time, show_window};
use crate::ui::{AppTray, TrayTask};

/// Menu labels are cut to this many characters.
const LABEL_LENGTH: usize = 48;

pub(super) fn attach(tray: &AppTray, ctx: &Arc<Context>) {
    let c = ctx.clone();
    tray.on_show_window(move || {
        if let Some(window) = c.window.upgrade() {
            show_window(&window);
        }
    });
    let c = ctx.clone();
    tray.on_toggle(move |key| toggle(&c, &key));
    let c = ctx.clone();
    tray.on_log_time(move || log_time::open(&c, None));
    // Timers are stopped once the event loop ends, in main.
    tray.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
}

/// Shows the running timer in the tooltip and icon, and the recent issues in the menu.
pub(super) fn render(ctx: &Context, snapshot: &Snapshot, now: DateTime<Utc>) {
    let Some(tray) = ctx.tray.upgrade() else {
        return;
    };
    let running: Vec<_> = snapshot
        .board
        .rows
        .iter()
        .filter(|row| row.running_since.is_some())
        .collect();
    let tip = match running.as_slice() {
        [] => "JIRA Time Logger · No timer running".to_owned(),
        [row] => format!(
            "{} · {}",
            row.task.key,
            format_clock(row.elapsed_seconds(now))
        ),
        rows => format!("{} timers running", rows.len()),
    };
    tray.set_tip(tip.into());
    tray.set_running(!running.is_empty());

    let recent: Vec<TrayTask> = snapshot
        .recent
        .iter()
        .map(|task| TrayTask {
            key: task.key.as_str().into(),
            label: shorten(&format!("{} · {}", task.key, task.summary)).into(),
            running: running.iter().any(|row| row.task.key == task.key),
        })
        .collect();
    let current = tray.get_recent();
    // Rebuild the menu only when it changes, not on every tick.
    if current.iter().ne(recent.iter().cloned()) {
        tray.set_recent(ModelRc::new(VecModel::from(recent)));
    }
}

fn shorten(text: &str) -> String {
    if text.chars().count() <= LABEL_LENGTH {
        return text.to_owned();
    }
    let cut: String = text.chars().take(LABEL_LENGTH - 1).collect();
    format!("{cut}…")
}
