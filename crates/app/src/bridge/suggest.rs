//! Suggestions while typing in the add-issue box: a quiet Jira search after a short pause.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use jtl_core::issue_key::IssueKey;
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};

use super::Context;
use super::add_issue::found_issue;
use crate::ui::{self, AppWindow};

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
    // A key or a link is added directly with Enter, so there's nothing to suggest.
    if text.chars().count() < MINIMUM_CHARS || IssueKey::find_in(&text).is_some() {
        pause.stop();
        show(ctx, Vec::new());
        return;
    }
    let ctx = ctx.clone();
    pause.start(TimerMode::SingleShot, PAUSE, move || {
        search(&ctx, text.clone(), round)
    });
}

fn search(ctx: &Arc<Context>, text: String, round: u64) {
    let ctx = ctx.clone();
    let runtime = ctx.services.runtime.clone();
    runtime.spawn(async move {
        // Failures stay quiet: the user is still typing, and Enter gives the full message.
        let found = ctx.services.tasks.search(&text).await.unwrap_or_default();
        let c = ctx.clone();
        let _ = ctx.window.upgrade_in_event_loop(move |_| {
            if c.suggest_round.load(Ordering::SeqCst) == round {
                show(&c, found.iter().map(found_issue).collect());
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
