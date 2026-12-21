//! A row's Send button (post its unposted time now) and its remove button.

use std::sync::Arc;

use chrono::Local;
use jtl_core::issue_key::IssueKey;
use jtl_core::tracking::posting::PostOptions;
use slint::ComponentHandle;

use super::Context;
use super::board::{notice, refresh, worklogs};
use crate::ui::{self, AppWindow, StatusKind};

pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>) {
    let board = window.global::<ui::Board>();
    let c = ctx.clone();
    board.on_send(move |key| send(&c, &key));
    let c = ctx.clone();
    board.on_hide(move |key| hide(&c, &key));
}

/// Queues the issue's unposted time with no comment. Each day's time is posted on its own day,
/// however much later Send is pressed.
fn send(ctx: &Arc<Context>, key: &str) {
    if super::show_recovery(ctx) {
        return;
    }
    let Some(key) = IssueKey::parse(key) else {
        return;
    };
    ctx.blocking(
        move |ctx| {
            let result = ctx
                .services
                .posting
                .post_timer(&key, &PostOptions::default(), &Local);
            (key, result)
        },
        |ctx, window, (key, result)| {
            match result {
                Ok(ids) => {
                    ctx.services.outbox.wake();
                    notice(
                        window,
                        StatusKind::Success,
                        format!(
                            "Queued {} for {key}. It's sent to Jira in the background.",
                            worklogs(ids.len())
                        ),
                    );
                }
                Err(error) => notice(
                    window,
                    StatusKind::Failure,
                    format!("Couldn't send {key}. {error}"),
                ),
            }
            refresh(ctx);
        },
    );
}

/// Takes the issue off the list. Refused while it has unposted time, so no time is lost.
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
                    format!("Removed {key} from the list. Add it again any time."),
                ),
                Err(error) => notice(window, StatusKind::Failure, error.to_string()),
            }
            refresh(ctx);
        },
    );
}
