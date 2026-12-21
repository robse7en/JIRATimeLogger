//! At startup, asks what to do with timers the last run left running.

use std::sync::Arc;

use chrono::Local;
use jtl_core::tracking::timer::{Interruption, RecoveryChoice};
use slint::ComponentHandle;

use super::board::refresh;
use super::{Context, lock, start_heartbeat};
use crate::ui::{self, AppWindow};

pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>, interruption: Option<Interruption>) {
    let recovery = window.global::<ui::Recovery>();
    let c = ctx.clone();
    recovery.on_keep(move || choose(&c, RecoveryChoice::KeepRunning));
    let c = ctx.clone();
    recovery.on_stop(move || choose(&c, RecoveryChoice::StopAtLastAlive));
    let c = ctx.clone();
    recovery.on_discard(move || choose(&c, RecoveryChoice::Discard));

    let Some(interruption) = interruption else {
        return;
    };
    let keys: Vec<String> = interruption
        .segments
        .iter()
        .map(|segment| segment.issue_key.to_string())
        .collect();
    let (seen, stop_label) = match interruption.last_alive {
        Some(at) => {
            let local = at.with_timezone(&Local);
            (
                format!(
                    "It was last running at {}.",
                    local.format("%H:%M on %a %-d %b")
                ),
                format!("Stop at {}", local.format("%H:%M")),
            )
        }
        None => (
            "There's no record of when it stopped.".to_owned(),
            "Stop, counting no time".to_owned(),
        ),
    };
    recovery.set_message(
        format!(
            "JIRA Time Logger didn't close normally while timing {}. {seen} Keep the timer \
             running, stop it then, or discard the time since it started.",
            keys.join(", ")
        )
        .into(),
    );
    recovery.set_stop_label(stop_label.into());
    recovery.set_open(true);
    *lock(&ctx.interruption) = Some(interruption);
}

fn choose(ctx: &Arc<Context>, choice: RecoveryChoice) {
    let Some(interruption) = lock(&ctx.interruption).clone() else {
        return;
    };
    ctx.blocking(
        move |ctx| ctx.services.timers.recover(&interruption, choice),
        |ctx, window, result| {
            // On failure the question stays open, so the user can choose again.
            if let Err(error) = result {
                window
                    .global::<ui::Recovery>()
                    .set_message(format!("Couldn't update the timers. {error} Try again.").into());
                return;
            }
            *lock(&ctx.interruption) = None;
            window.global::<ui::Recovery>().set_open(false);
            start_heartbeat(ctx);
            refresh(ctx);
        },
    );
}
