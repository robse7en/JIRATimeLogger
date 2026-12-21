//! Suggestions while typing in the add-issue box: after a short pause, a quiet Jira search, or a
//! lookup of the typed key or link (Jira's text search doesn't match issue keys).

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use jtl_core::issue_key::IssueKey;
use jtl_core::jira::JiraError;
use jtl_core::tracking::tasks::TaskError;
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};

use super::Context;
use super::add_issue::found_issue;
use super::board::notice;
use crate::ui::{self, AppWindow, StatusKind};

/// How long typing must pause before a search is sent, so Jira isn't asked on every key.
const PAUSE: Duration = Duration::from_millis(300);
/// The shortest text worth searching for.
const MINIMUM_CHARS: usize = 2;

pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>) {
    // The timer stays on the UI thread, inside the callback that restarts it.
    let pause = Rc::new(Timer::default());
    let c = ctx.clone();
    window
        .global::<ui::Board>()
        .on_add_edited(move |text| edited(&c, &pause, text.trim().to_owned()));
}

/// Starts a new suggestion round. Every earlier one, still waiting or in flight, is dropped.
pub(super) fn cancel(ctx: &Context) -> u64 {
    ctx.suggest_round.fetch_add(1, Ordering::SeqCst) + 1
}

fn edited(ctx: &Arc<Context>, pause: &Timer, text: String) {
    let round = cancel(ctx);
    let key = IssueKey::find_in(&text);
    // Earlier suggestions were for other text; with a key, Enter must not add a stale one.
    if text.chars().count() < MINIMUM_CHARS || key.is_some() {
        show(ctx, Vec::new());
    }
    if text.chars().count() < MINIMUM_CHARS {
        pause.stop();
        return;
    }
    let ctx = ctx.clone();
    pause.start(TimerMode::SingleShot, PAUSE, move || {
        search(&ctx, text.clone(), key.clone(), round)
    });
}

fn search(ctx: &Arc<Context>, text: String, key: Option<IssueKey>, round: u64) {
    let ctx = ctx.clone();
    let runtime = ctx.services.runtime.clone();
    runtime.spawn(async move {
        let tasks = &ctx.services.tasks;
        // A bare key also finds the keys that start with it; a pasted link means one issue.
        let found = match &key {
            Some(key) if IssueKey::parse(&text).is_some() => tasks.suggest_key(key).await,
            Some(key) => tasks.lookup(key).await.map(|task| vec![task]),
            None => tasks.search(&text).await,
        };
        // A typed key that doesn't exist is said straight away. Other failures stay quiet: the
        // user is still typing, and Enter gives the full message.
        let missing = match &found {
            Err(TaskError::Jira(error @ JiraError::IssueNotFound { .. })) => {
                Some(error.to_string())
            }
            _ => None,
        };
        let found = found.unwrap_or_default();
        let c = ctx.clone();
        let _ = ctx.window.upgrade_in_event_loop(move |window| {
            if c.suggest_round.load(Ordering::SeqCst) != round {
                return;
            }
            show(&c, found.iter().map(found_issue).collect());
            if key.is_some() {
                match missing {
                    Some(message) => notice(&window, StatusKind::Failure, message),
                    None => notice(&window, StatusKind::Idle, ""),
                }
            }
        });
    });
}

fn show(ctx: &Context, found: Vec<ui::FoundIssue>) {
    if let Some(window) = ctx.window.upgrade() {
        window
            .global::<ui::Board>()
            .set_found(ModelRc::new(VecModel::from(found)));
    }
}
