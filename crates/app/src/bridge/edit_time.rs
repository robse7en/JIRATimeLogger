//! The Edit unposted time dialog: load an issue's entries, let the user change them, and apply
//! every change together on Save.

use std::sync::Arc;

use chrono::{Datelike, Local, NaiveDate, NaiveTime, Timelike};
use jtl_core::issue_key::IssueKey;
use jtl_core::time::round_to_minute;
use jtl_core::tracking::entries::{EntryEdit, UnpostedEntry};
use jtl_core::tracking::model::SegmentOrigin;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::board::{notice, refresh};
use super::log_time::{PICKER_MAX_MINUTES, from_ui_date, to_ui_date};
use super::{Context, lock};
use crate::ui::{self, AppWindow, StatusKind};

/// The entries the dialog was opened with, to send only what changed.
#[derive(Default)]
pub(super) struct Draft {
    key: Option<IssueKey>,
    ids: Vec<i64>,
    /// Exact lengths. The pickers show minutes up to 12 h 59 m, so an untouched length is
    /// taken from here rather than from the pickers.
    seconds: Vec<i64>,
    original: Vec<ui::EditEntry>,
}

pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>) {
    let c = ctx.clone();
    window
        .global::<ui::Board>()
        .on_edit(move |key| open(&c, &key));
    let edit = window.global::<ui::EditTime>();
    let c = ctx.clone();
    edit.on_date_picked(move |index, date| change_row(&c, index, |row| set_date(row, &date)));
    let c = ctx.clone();
    edit.on_toggle_delete(move |index| change_row(&c, index, |row| row.deleted = !row.deleted));
    let c = ctx.clone();
    edit.on_save(move || save(&c));
    let c = ctx.clone();
    edit.on_cancel(move || close(&c));
}

fn open(ctx: &Arc<Context>, key: &str) {
    if super::show_recovery(ctx) {
        return;
    }
    let Some(key) = IssueKey::parse(key) else {
        return;
    };
    ctx.blocking(
        move |ctx| {
            let entries = ctx.services.entries.entries(&key, &Local);
            (key, entries)
        },
        |ctx, window, (key, result)| match result {
            Ok(entries) if entries.is_empty() => notice(
                window,
                StatusKind::Failure,
                format!("{key} has no finished, unposted time to edit."),
            ),
            Ok(entries) => show(ctx, window, key, &entries),
            Err(error) => notice(
                window,
                StatusKind::Failure,
                format!("Couldn't load {key}'s unposted time. {error}"),
            ),
        },
    );
}

fn show(ctx: &Context, window: &AppWindow, key: IssueKey, entries: &[UnpostedEntry]) {
    let rows: Vec<ui::EditEntry> = entries.iter().map(ui_entry).collect();
    let running = lock(&ctx.board).as_ref().is_some_and(|snapshot| {
        let rows = &snapshot.board.rows;
        rows.iter()
            .any(|row| row.task.key == key && row.running_since.is_some())
    });
    let note = if running {
        format!("A timer is running on {key}. Its time appears here once you stop it.")
    } else {
        String::new()
    };
    let edit = window.global::<ui::EditTime>();
    edit.set_title(format!("Edit unposted time · {key}").into());
    edit.set_entries(ModelRc::new(VecModel::from(rows.clone())));
    edit.set_note(note.into());
    edit.set_error("".into());
    edit.set_busy(false);
    edit.set_open(true);
    *lock(&ctx.edit_time) = Draft {
        key: Some(key),
        ids: entries.iter().map(|entry| entry.id).collect(),
        seconds: entries.iter().map(|entry| entry.seconds).collect(),
        original: rows,
    };
}

fn ui_entry(entry: &UnpostedEntry) -> ui::EditEntry {
    let minutes = (round_to_minute(entry.seconds) / 60).clamp(0, PICKER_MAX_MINUTES);
    let mut row = ui::EditEntry {
        start_hour: entry.start.hour() as i32,
        start_minute: entry.start.minute() as i32,
        hours: (minutes / 60) as i32,
        minutes: (minutes % 60) as i32,
        deleted: false,
        origin: match entry.origin {
            SegmentOrigin::Timer => "Timer".into(),
            SegmentOrigin::Manual => "Manual".into(),
        },
        ..Default::default()
    };
    set_date(&mut row, &to_ui_date(entry.date));
    row
}

fn set_date(row: &mut ui::EditEntry, date: &ui::Date) {
    row.date = date.clone();
    row.date_label = from_ui_date(date).map_or_else(String::new, label).into();
}

/// "Mon 21 Dec", with the year only when it isn't this year.
fn label(date: NaiveDate) -> String {
    if date.year() == Local::now().year() {
        date.format("%a %-d %b").to_string()
    } else {
        date.format("%a %-d %b %Y").to_string()
    }
}

fn change_row(ctx: &Context, index: i32, change: impl FnOnce(&mut ui::EditEntry)) {
    let Some(window) = ctx.window.upgrade() else {
        return;
    };
    let entries = window.global::<ui::EditTime>().get_entries();
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    if let Some(mut row) = entries.row_data(index) {
        change(&mut row);
        entries.set_row_data(index, row);
    }
}

fn save(ctx: &Arc<Context>) {
    let Some(window) = ctx.window.upgrade() else {
        return;
    };
    let edit = window.global::<ui::EditTime>();
    if edit.get_busy() {
        return;
    }
    let rows: Vec<ui::EditEntry> = edit.get_entries().iter().collect();
    let (key, edits) = {
        let draft = lock(&ctx.edit_time);
        (draft.key.clone(), edits(&draft, &rows))
    };
    let (Some(key), edits) = (key, edits) else {
        return;
    };
    let edits = match edits {
        Ok(edits) if edits.is_empty() => return close(ctx),
        Ok(edits) => edits,
        Err(message) => return edit.set_error(message.into()),
    };
    edit.set_busy(true);
    edit.set_error("".into());
    ctx.blocking(
        move |ctx| ctx.services.entries.apply(&edits, &Local),
        move |ctx, window, result| {
            let edit = window.global::<ui::EditTime>();
            edit.set_busy(false);
            if let Err(error) = result {
                edit.set_error(error.to_string().into());
                return;
            }
            close(ctx);
            notice(
                window,
                StatusKind::Success,
                format!("Saved your changes to {key}'s unposted time."),
            );
            refresh(ctx);
        },
    );
}

/// What changed: deleted rows, and rows that differ from how they were opened.
fn edits(draft: &Draft, rows: &[ui::EditEntry]) -> Result<Vec<EntryEdit>, &'static str> {
    let mut edits = Vec::new();
    let originals = draft.ids.iter().zip(&draft.seconds).zip(&draft.original);
    for (((id, seconds), original), row) in originals.zip(rows) {
        if row.deleted {
            edits.push(EntryEdit::Delete { id: *id });
            continue;
        }
        if row == original {
            continue;
        }
        let date = from_ui_date(&row.date).ok_or("Choose a date for every entry.")?;
        let start = NaiveTime::from_hms_opt(
            u32::try_from(row.start_hour).map_err(|_| "Choose a start time.")?,
            u32::try_from(row.start_minute).map_err(|_| "Choose a start time.")?,
            0,
        )
        .ok_or("Choose a start time.")?;
        let length_unchanged = (row.hours, row.minutes) == (original.hours, original.minutes);
        edits.push(EntryEdit::Change {
            id: *id,
            date,
            start,
            seconds: if length_unchanged {
                *seconds
            } else {
                i64::from(row.hours * 60 + row.minutes) * 60
            },
        });
    }
    Ok(edits)
}

fn close(ctx: &Context) {
    *lock(&ctx.edit_time) = Draft::default();
    if let Some(window) = ctx.window.upgrade() {
        window.global::<ui::EditTime>().set_open(false);
    }
}
