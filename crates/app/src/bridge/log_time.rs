//! The Log time dialog: fill it in, show what will be sent, and queue the worklog.

use std::sync::Arc;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveTime, Timelike};
use jtl_core::issue_key::IssueKey;
use jtl_core::time::{format_duration, round_to_minute};
use jtl_core::tracking::model::EstimateAdjustment;
use jtl_core::tracking::posting::{ManualEntry, PostError, PostOptions, TimerDraft};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::board::{notice, refresh};
use super::log_time_summary::{manual_summary, timer_summary};
use super::{Context, lock};
use crate::ui::{self, AppWindow, StatusKind};

/// The longest duration the hour picker shows (12 h 59 m).
pub(super) const PICKER_MAX_MINUTES: i64 = 12 * 60 + 59;
/// A manual entry starts at this length.
const DEFAULT_MANUAL_MINUTES: i64 = 30;

/// What the dialog was opened with.
#[derive(Default)]
pub(super) struct Draft {
    keys: Vec<IssueKey>,
    timer: Option<TimerDraft>,
}

pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>) {
    let log_time = window.global::<ui::LogTime>();
    let c = ctx.clone();
    log_time.on_issue_changed(move || load_timer(&c));
    let c = ctx.clone();
    log_time.on_changed(move || update_summary(&c));
    let c = ctx.clone();
    log_time.on_start_now_minus(move || start_now_minus(&c));
    let c = ctx.clone();
    log_time.on_post(move || save(&c, true));
    let c = ctx.clone();
    log_time.on_save_draft(move || save(&c, false));
    let c = ctx.clone();
    log_time.on_cancel(move || {
        if let Some(window) = c.window.upgrade() {
            window.global::<ui::LogTime>().set_open(false);
        }
    });
}

/// Opens the dialog on `key`, or on the running issue, or on the first one.
pub(super) fn open(ctx: &Arc<Context>, key: Option<&str>) {
    if super::show_recovery(ctx) {
        return;
    }
    let Some(window) = ctx.window.upgrade() else {
        return;
    };
    super::show_window(&window);
    let rows = match lock(&ctx.board).as_ref() {
        Some(snapshot) => snapshot.board.rows.clone(),
        None => Vec::new(),
    };
    if rows.is_empty() {
        notice(
            &window,
            StatusKind::Failure,
            "Add an issue first, then log time on it.",
        );
        return;
    }
    let index = rows
        .iter()
        .position(|row| Some(row.task.key.as_str()) == key)
        .or_else(|| rows.iter().position(|row| row.running_since.is_some()))
        .unwrap_or(0);
    let labels: Vec<SharedString> = rows
        .iter()
        .map(|row| format!("{} · {}", row.task.key, row.task.summary).into())
        .collect();
    *lock(&ctx.log_time) = Draft {
        keys: rows.into_iter().map(|row| row.task.key).collect(),
        timer: None,
    };

    let log_time = window.global::<ui::LogTime>();
    log_time.set_issue_labels(ModelRc::new(VecModel::from(labels)));
    log_time.set_issue_index(index as i32);
    log_time.set_date(to_ui_date(Local::now().date_naive()));
    log_time.set_comment("".into());
    log_time.set_estimate_mode(0);
    log_time.set_estimate_hours(0);
    log_time.set_estimate_minutes(0);
    log_time.set_error("".into());
    log_time.set_busy(false);
    log_time.set_open(true);
    load_timer(ctx);
}

/// Loads the chosen issue's unposted timer time; with none, switches to a manual entry.
fn load_timer(ctx: &Arc<Context>) {
    let Some(key) = selected_key(ctx) else {
        return;
    };
    ctx.blocking(
        move |ctx| ctx.services.posting.timer_draft(&key, &Local),
        |ctx, window, result| {
            let log_time = window.global::<ui::LogTime>();
            let draft = result.ok().filter(|draft| draft.seconds() > 0);
            log_time.set_timer_available(draft.is_some());
            log_time.set_timer_editable(draft.as_ref().is_none_or(|d| d.days.len() <= 1));
            match &draft {
                Some(timer) => {
                    log_time.set_timer_label(
                        format!(
                            "From timer · {}",
                            format_duration(round_to_minute(timer.seconds()))
                        )
                        .into(),
                    );
                    log_time.set_manual(false);
                    set_duration(&log_time, round_to_minute(timer.seconds()) / 60);
                }
                None => {
                    log_time.set_timer_label("From timer (nothing unposted)".into());
                    log_time.set_manual(true);
                    set_duration(&log_time, DEFAULT_MANUAL_MINUTES);
                }
            }
            log_time.set_duration_touched(false);
            lock(&ctx.log_time).timer = draft;
            start_now_minus(ctx);
        },
    );
}

fn set_duration(log_time: &ui::LogTime, minutes: i64) {
    let minutes = minutes.clamp(0, PICKER_MAX_MINUTES);
    log_time.set_hours((minutes / 60) as i32);
    log_time.set_minutes((minutes % 60) as i32);
}

/// Sets today's date and a start time of now minus the time spent.
fn start_now_minus(ctx: &Arc<Context>) {
    let Some(window) = ctx.window.upgrade() else {
        return;
    };
    let log_time = window.global::<ui::LogTime>();
    let spent = Duration::minutes(i64::from(
        log_time.get_hours() * 60 + log_time.get_minutes(),
    ));
    let start = Local::now() - spent;
    log_time.set_date(to_ui_date(start.date_naive()));
    log_time.set_start_hour(start.hour() as i32);
    log_time.set_start_minute(start.minute() as i32);
    update_summary(ctx);
}

/// Says exactly what will be sent, including the time zone offset Jira will get.
fn update_summary(ctx: &Context) {
    let Some(window) = ctx.window.upgrade() else {
        return;
    };
    let log_time = window.global::<ui::LogTime>();
    let date = from_ui_date(&log_time.get_date());
    log_time.set_date_label(
        date.map_or_else(String::new, |d| d.format("%a %-d %b %Y").to_string())
            .into(),
    );
    let minutes = i64::from(log_time.get_hours() * 60 + log_time.get_minutes());
    let line = if log_time.get_manual() {
        manual_summary(date, start_time(&log_time), minutes)
    } else {
        timer_summary(
            lock(&ctx.log_time).timer.as_ref(),
            log_time.get_duration_touched(),
            minutes,
        )
    };
    log_time.set_summary_line(line.into());
}

/// Queues the worklog (`post`), or saves a manual entry as unposted time.
fn save(ctx: &Arc<Context>, post: bool) {
    let (Some(window), Some(key)) = (ctx.window.upgrade(), selected_key(ctx)) else {
        return;
    };
    let log_time = window.global::<ui::LogTime>();
    if log_time.get_busy() {
        return;
    }
    let seconds = i64::from(log_time.get_hours() * 60 + log_time.get_minutes()) * 60;
    let manual = log_time.get_manual();
    let options = PostOptions {
        seconds: (!manual && log_time.get_duration_touched()).then_some(seconds),
        comment: log_time.get_comment().to_string(),
        estimate: estimate(&log_time),
    };
    let entry = match manual_entry(&log_time, &key, seconds, &options, post) {
        Ok(entry) => entry,
        Err(message) => {
            log_time.set_error(message.into());
            return;
        }
    };
    log_time.set_busy(true);
    log_time.set_error("".into());
    ctx.blocking(
        move |ctx| match &entry {
            Some(entry) => ctx.services.posting.add_manual(entry, &Local).map(|_| ()),
            None => ctx
                .services
                .posting
                .post_timer(&key, &options, &Local)
                .map(|_| ()),
        },
        move |ctx, window, result| finish(ctx, window, result, post),
    );
}

/// The manual entry to save, or `None` when posting timer time.
fn manual_entry(
    log_time: &ui::LogTime,
    key: &IssueKey,
    seconds: i64,
    options: &PostOptions,
    post: bool,
) -> Result<Option<ManualEntry>, &'static str> {
    if !log_time.get_manual() {
        return Ok(None);
    }
    let date = from_ui_date(&log_time.get_date()).ok_or("Choose the date you worked.")?;
    let start = start_time(log_time).ok_or("Choose when you started.")?;
    Ok(Some(ManualEntry {
        key: key.clone(),
        date,
        start,
        seconds,
        options: options.clone(),
        post,
    }))
}

fn finish(ctx: &Arc<Context>, window: &AppWindow, result: Result<(), PostError>, post: bool) {
    let log_time = window.global::<ui::LogTime>();
    log_time.set_busy(false);
    if let Err(error) = result {
        log_time.set_error(error.to_string().into());
        return;
    }
    log_time.set_open(false);
    let message = if post {
        ctx.services.outbox.wake();
        "Queued. It's sent to Jira in the background; the status bar shows progress."
    } else {
        "Saved as unposted time. Post it from Log time when you're ready."
    };
    notice(window, StatusKind::Success, message);
    refresh(ctx);
}

fn estimate(log_time: &ui::LogTime) -> EstimateAdjustment {
    let seconds =
        i64::from(log_time.get_estimate_hours() * 60 + log_time.get_estimate_minutes()) * 60;
    match log_time.get_estimate_mode() {
        1 => EstimateAdjustment::Leave,
        2 => EstimateAdjustment::SetTo(seconds),
        3 => EstimateAdjustment::ReduceBy(seconds),
        _ => EstimateAdjustment::Auto,
    }
}

fn selected_key(ctx: &Context) -> Option<IssueKey> {
    let window = ctx.window.upgrade()?;
    let index = usize::try_from(window.global::<ui::LogTime>().get_issue_index()).ok()?;
    lock(&ctx.log_time).keys.get(index).cloned()
}

fn start_time(log_time: &ui::LogTime) -> Option<NaiveTime> {
    NaiveTime::from_hms_opt(
        u32::try_from(log_time.get_start_hour()).ok()?,
        u32::try_from(log_time.get_start_minute()).ok()?,
        0,
    )
}

pub(super) fn to_ui_date(date: NaiveDate) -> ui::Date {
    ui::Date {
        year: date.year(),
        month: date.month() as i32,
        day: date.day() as i32,
    }
}

pub(super) fn from_ui_date(date: &ui::Date) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(
        date.year,
        u32::try_from(date.month).ok()?,
        u32::try_from(date.day).ok()?,
    )
}
