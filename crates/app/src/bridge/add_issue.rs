//! The add-issue box: add by key or Jira link, or search and pick.

use std::sync::Arc;

use jtl_core::issue_key::IssueKey;
use jtl_core::tracking::model::Task;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::board::{notice, refresh};
use super::{Context, suggest};
use crate::ui::{self, AppWindow, StatusKind};

pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>) {
    let board = window.global::<ui::Board>();
    let c = ctx.clone();
    board.on_add(move || add_from_text(&c));
    let c = ctx.clone();
    board.on_add_found(move |key| add_key(&c, &key));
    let c = ctx.clone();
    board.on_clear_found(move || clear_found(&c));
}

fn add_from_text(ctx: &Arc<Context>) {
    let Some(window) = ctx.window.upgrade() else {
        return;
    };
    let text = window.global::<ui::Board>().get_add_text();
    if let Some(key) = IssueKey::find_in(&text) {
        add_key(ctx, key.as_str());
        return;
    }
    if text.trim().chars().count() < 2 {
        notice(
            &window,
            StatusKind::Failure,
            "Type an issue key, a Jira link, or at least 2 letters to search.",
        );
        return;
    }
    search(ctx, &window, text.trim().to_owned());
}

fn search(ctx: &Arc<Context>, window: &AppWindow, text: String) {
    // This search replaces any suggestion still on its way.
    suggest::cancel(ctx);
    window.global::<ui::Board>().set_adding(true);
    notice(window, StatusKind::Pending, "Searching Jira…");
    let ctx = ctx.clone();
    let runtime = ctx.services.runtime.clone();
    runtime.spawn(async move {
        let result = ctx.services.tasks.search(&text).await;
        let _ = ctx.window.upgrade_in_event_loop(move |window| {
            let board = window.global::<ui::Board>();
            board.set_adding(false);
            match result {
                Ok(found) if found.is_empty() => {
                    notice(
                        &window,
                        StatusKind::Failure,
                        format!("No issues match “{text}”."),
                    );
                }
                Ok(found) => {
                    notice(&window, StatusKind::Idle, "");
                    board.set_found(ModelRc::new(VecModel::from(
                        found.iter().map(found_issue).collect::<Vec<_>>(),
                    )));
                }
                Err(error) => notice(
                    &window,
                    StatusKind::Failure,
                    format!("Search failed. {error}"),
                ),
            }
        });
    });
}

pub(super) fn found_issue(task: &Task) -> ui::FoundIssue {
    ui::FoundIssue {
        key: task.key.as_str().into(),
        summary: task.summary.as_str().into(),
        status: task.status.as_str().into(),
    }
}

fn add_key(ctx: &Arc<Context>, key: &str) {
    let (Some(window), Some(key)) = (ctx.window.upgrade(), IssueKey::parse(key)) else {
        return;
    };
    // A late suggestion must not reopen the list once the issue is added.
    suggest::cancel(ctx);
    window.global::<ui::Board>().set_adding(true);
    notice(&window, StatusKind::Pending, format!("Adding {key}…"));
    let ctx = ctx.clone();
    let runtime = ctx.services.runtime.clone();
    runtime.spawn(async move {
        let result = ctx.services.tasks.add(&key).await;
        let c = ctx.clone();
        let _ = ctx.window.upgrade_in_event_loop(move |window| {
            let board = window.global::<ui::Board>();
            board.set_adding(false);
            match result {
                Ok(task) => {
                    board.set_add_text("".into());
                    board.set_found(ModelRc::default());
                    notice(&window, StatusKind::Success, format!("Added {}.", task.key));
                    refresh(&c);
                }
                Err(error) => notice(
                    &window,
                    StatusKind::Failure,
                    format!("Couldn't add {key}. {error}"),
                ),
            }
        });
    });
}

fn clear_found(ctx: &Context) {
    suggest::cancel(ctx);
    if let Some(window) = ctx.window.upgrade() {
        window.global::<ui::Board>().set_found(ModelRc::default());
    }
}
