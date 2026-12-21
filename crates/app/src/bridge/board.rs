//! The task list: loading it, ticking the clocks, and the row and add-issue callbacks.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use jtl_core::issue_key::IssueKey;
use jtl_core::store::OutboxSummary;
use jtl_core::time::{format_clock, format_duration, local_date};
use jtl_core::tracking::model::{StatusCategory, Task, TimerMode};
use jtl_core::tracking::tasks::{Board, TaskError, TaskRow};
use jtl_core::tracking::timer::TimerError;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{Context, lock, log_time, tray};
use crate::ui::{self, AppWindow, StatusKind};

/// How many recent issues the tray menu offers.
const RECENT_IN_TRAY: usize = 5;
/// Reload from the database at least this often, so a new day starts on time.
const RELOAD_EVERY_TICKS: u32 = 60;

/// The latest task list from the database. The clocks are worked out from it each second.
pub(super) struct Snapshot {
    pub board: Board,
    pub recent: Vec<Task>,
    pub mode: TimerMode,
}

pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>) {
    let board = window.global::<ui::Board>();
    let c = ctx.clone();
    board.on_toggle(move |key| toggle(&c, &key));
    let c = ctx.clone();
    board.on_hide(move |key| hide(&c, &key));
    let c = ctx.clone();
    board.on_open_issue(move |key| open_issue(&c, &key));
    let c = ctx.clone();
    board.on_log_time(move |key| log_time::open(&c, Some(key.as_str())));
    let c = ctx.clone();
    board.on_set_multiple(move |multiple| set_multiple(&c, multiple));
    let c = ctx.clone();
    board.on_retry(move || retry(&c));
    let c = ctx.clone();
    window.on_log_time(move || log_time::open(&c, None));
}

/// Reloads the task list from the database and shows it.
pub(super) fn refresh(ctx: &Arc<Context>) {
    ctx.blocking(load, |ctx, window, result| match result {
        Ok(snapshot) => {
            *lock(&ctx.board) = Some(snapshot);
            render(ctx, window);
        }
        Err(error) => notice(
            window,
            StatusKind::Failure,
            format!("Couldn't load your issues. {error}"),
        ),
    });
}

fn load(ctx: &Context) -> Result<Snapshot, TaskError> {
    let services = &ctx.services;
    Ok(Snapshot {
        board: services.tasks.board(&Local)?,
        recent: services.tasks.recent(RECENT_IN_TRAY)?,
        mode: services.timers.mode()?,
    })
}

pub(super) fn start_ticking(ctx: &Arc<Context>) -> slint::Timer {
    let timer = slint::Timer::default();
    let ctx = ctx.clone();
    let mut ticks = 0;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(1),
        move || {
            ticks += 1;
            let now = ctx.services.clock.now();
            let new_day = lock(&ctx.board)
                .as_ref()
                .is_some_and(|s| s.board.today != local_date(now, &Local));
            if ticks % RELOAD_EVERY_TICKS == 0 || new_day {
                refresh(&ctx);
            }
            if let Some(window) = ctx.window.upgrade() {
                render(&ctx, &window);
            }
        },
    );
    timer
}

/// Shows the snapshot at the current time: rows, totals, outbox and the tray.
fn render(ctx: &Context, window: &AppWindow) {
    let now = ctx.services.clock.now();
    let guard = lock(&ctx.board);
    let Some(snapshot) = guard.as_ref() else {
        return;
    };
    let board = &snapshot.board;
    let ui_board = window.global::<ui::Board>();
    set_rows(
        &ui_board,
        board.rows.iter().map(|row| ui_row(row, now)).collect(),
    );
    ui_board.set_day_label(format!("Today · {}", board.today.format("%a %-d %b")).into());
    ui_board.set_today_total(format_duration(board.today_seconds(now)).into());
    ui_board.set_unposted_total(format_duration(board.unposted_seconds(now)).into());
    ui_board.set_multiple_mode(snapshot.mode == TimerMode::Multiple);
    show_outbox(&ui_board, &board.outbox);
    tray::render(ctx, snapshot, now);
}

fn ui_row(row: &TaskRow, now: DateTime<Utc>) -> ui::TaskRow {
    let task = &row.task;
    ui::TaskRow {
        key: task.key.as_str().into(),
        summary: task.summary.as_str().into(),
        status: task.status.as_str().into(),
        category: match task.status_category {
            StatusCategory::ToDo => ui::Category::Todo,
            StatusCategory::InProgress => ui::Category::Progress,
            StatusCategory::Done => ui::Category::Done,
        },
        running: row.running_since.is_some(),
        elapsed: format_clock(row.elapsed_seconds(now)).into(),
        today: format_duration(row.today_seconds(now)).into(),
        unposted: format_duration(row.unposted_seconds(now)).into(),
    }
}

/// Updates the rows in place, so a focused button keeps its focus as the clocks tick.
fn set_rows(board: &ui::Board, rows: Vec<ui::TaskRow>) {
    let model = board.get_rows();
    let Some(current) = model.as_any().downcast_ref::<VecModel<ui::TaskRow>>() else {
        board.set_rows(ModelRc::new(VecModel::from(rows)));
        return;
    };
    if current.row_count() != rows.len() {
        current.set_vec(rows);
        return;
    }
    for (index, row) in rows.into_iter().enumerate() {
        if current.row_data(index).as_ref() != Some(&row) {
            current.set_row_data(index, row);
        }
    }
}

fn show_outbox(board: &ui::Board, outbox: &OutboxSummary) {
    let (kind, message) = match (outbox.waiting, outbox.failed) {
        (_, failed) if failed > 0 => (
            StatusKind::Failure,
            format!(
                "{} not posted. {}",
                worklogs(failed),
                outbox.latest_error.as_deref().unwrap_or_default()
            ),
        ),
        (0, _) => (StatusKind::Idle, "Nothing waiting to post.".to_owned()),
        (waiting, _) => (
            StatusKind::Pending,
            format!("Posting {}…", worklogs(waiting)),
        ),
    };
    board.set_outbox_kind(kind);
    board.set_outbox_message(message.into());
    board.set_outbox_can_retry(outbox.failed > 0);
}

fn worklogs(count: usize) -> String {
    if count == 1 {
        "1 worklog".to_owned()
    } else {
        format!("{count} worklogs")
    }
}

/// A one-line message under the add-issue box.
pub(super) fn notice(window: &AppWindow, kind: StatusKind, message: impl Into<SharedString>) {
    let board = window.global::<ui::Board>();
    board.set_add_kind(kind);
    board.set_add_message(message.into());
}

pub(super) fn toggle(ctx: &Arc<Context>, key: &str) {
    if super::show_recovery(ctx) {
        return;
    }
    let Some(key) = IssueKey::parse(key) else {
        return;
    };
    ctx.blocking(
        move |ctx| ctx.services.timers.toggle(&key),
        |ctx, window, result| {
            if let Err(error) = result {
                notice(
                    window,
                    StatusKind::Failure,
                    format!("Couldn't change the timer. {error}"),
                );
            }
            refresh(ctx);
        },
    );
}

fn hide(ctx: &Arc<Context>, key: &str) {
    let Some(key) = IssueKey::parse(key) else {
        return;
    };
    ctx.blocking(
        move |ctx| ctx.services.tasks.hide(&key).map(|()| key),
        |ctx, window, result| {
            match result {
                Ok(key) => notice(
                    window,
                    StatusKind::Success,
                    format!("Hid {key}. Add it again any time."),
                ),
                Err(error) => notice(window, StatusKind::Failure, error.to_string()),
            }
            refresh(ctx);
        },
    );
}

fn open_issue(ctx: &Arc<Context>, key: &str) {
    let key = key.to_owned();
    ctx.blocking(
        move |ctx| {
            let site = ctx
                .services
                .connection
                .load()
                .map_err(|e| e.to_string())?
                .site_url;
            let url = format!("{}/browse/{key}", site.trim_end_matches('/'));
            ctx.services.urls.open_url(&url).map_err(|e| e.to_string())
        },
        |_, window, result| {
            if let Err(error) = result {
                notice(
                    window,
                    StatusKind::Failure,
                    format!("Couldn't open the issue. {error}"),
                );
            }
        },
    );
}

fn set_multiple(ctx: &Arc<Context>, multiple: bool) {
    let mode = if multiple {
        TimerMode::Multiple
    } else {
        TimerMode::Single
    };
    ctx.blocking(
        move |ctx| ctx.services.timers.set_mode(mode),
        |ctx, window, result| {
            let message = match result {
                Err(TimerError::TooManyRunning { running }) => {
                    format!("{running} timers are running. Stop all but one to switch to Single.")
                }
                Err(error) => error.to_string(),
                Ok(()) => String::new(),
            };
            window
                .global::<ui::Board>()
                .set_mode_message(message.into());
            refresh(ctx);
        },
    );
}

fn retry(ctx: &Arc<Context>) {
    ctx.blocking(
        |ctx| ctx.services.outbox.retry_failed(),
        |ctx, window, result| {
            match result {
                Ok(()) => ctx.services.outbox.wake(),
                Err(error) => notice(
                    window,
                    StatusKind::Failure,
                    format!("Couldn't retry. {error}"),
                ),
            }
            refresh(ctx);
        },
    );
}
