//! The Jira connection settings: load, save and test them, and show the connection status.

use std::sync::Arc;

use jtl_core::connection::{ConnectionError, ConnectionForm, FieldErrors, SavedConnection};
use jtl_core::jira::{API_TOKEN_PAGE_URL, ApiToken, JiraUser, TokenKind};
use slint::ComponentHandle;

use super::Context;
use crate::ui::{self, AppWindow, Page, StatusKind};

/// Wires the settings page's callbacks and loads the saved settings.
pub(super) fn attach(window: &AppWindow, ctx: &Arc<Context>) {
    on_save(window, ctx.clone());
    on_test(window, ctx.clone());
    on_open_token_page(window, ctx.clone());
    load_saved(ctx.clone());
}

fn on_save(window: &AppWindow, ctx: Arc<Context>) {
    let weak = window.as_weak();
    window.on_save_connection(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let form = read_form(&window);
        show_field_errors(&window, &FieldErrors::default());
        window.set_save_kind(StatusKind::Pending);
        window.set_save_message("Saving…".into());

        let ctx = ctx.clone();
        ctx.clone().services.runtime.spawn_blocking(move || {
            let result = ctx.services.connection.save(&form);
            let saved = result.is_ok();
            let _ = ctx
                .window
                .upgrade_in_event_loop(move |window| show_save_result(&window, result));
            if saved {
                check_saved_connection(ctx);
            }
        });
    });
}

fn on_test(window: &AppWindow, ctx: Arc<Context>) {
    let weak = window.as_weak();
    window.on_test_connection(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let form = read_form(&window);
        show_field_errors(&window, &FieldErrors::default());
        show_checking(&window);

        let connection = ctx.services.connection.clone();
        let weak = weak.clone();
        ctx.services.runtime.spawn(async move {
            let result = connection.test(&form).await.map(Some);
            let _ =
                weak.upgrade_in_event_loop(move |window| show_connection_result(&window, result));
        });
    });
}

fn on_open_token_page(window: &AppWindow, ctx: Arc<Context>) {
    let weak = window.as_weak();
    window.on_open_token_page(move || {
        if ctx.services.urls.open_url(API_TOKEN_PAGE_URL).is_ok() {
            return;
        }
        if let Some(window) = weak.upgrade() {
            window.set_save_kind(StatusKind::Failure);
            window.set_save_message(
                format!(
                    "Couldn't open your browser. Go to {API_TOKEN_PAGE_URL} to create a token."
                )
                .into(),
            );
        }
    });
}

fn load_saved(ctx: Arc<Context>) {
    ctx.clone().services.runtime.spawn_blocking(move || {
        let result = ctx.services.connection.load();
        let _ = ctx
            .window
            .upgrade_in_event_loop(move |window| show_saved(&window, result));
        check_saved_connection(ctx);
    });
}

/// Signs in with the saved settings and shows the result.
fn check_saved_connection(ctx: Arc<Context>) {
    let _ = ctx
        .window
        .upgrade_in_event_loop(|window| show_checking(&window));
    ctx.clone().services.runtime.spawn(async move {
        let result = ctx.services.connection.test_saved().await;
        let _ = ctx
            .window
            .upgrade_in_event_loop(move |window| show_connection_result(&window, result));
    });
}

fn read_form(window: &AppWindow) -> ConnectionForm {
    let token = window.get_token();
    let token = token.trim();
    ConnectionForm {
        site_url: window.get_site_url().into(),
        email: window.get_email().into(),
        token_kind: if window.get_token_scoped() {
            TokenKind::Scoped
        } else {
            TokenKind::Classic
        },
        token: (!token.is_empty()).then(|| ApiToken::new(token)),
    }
}

fn show_saved(window: &AppWindow, result: Result<SavedConnection, ConnectionError>) {
    match result {
        Ok(saved) => {
            // First run: go straight to the connection settings.
            if saved.site_url.is_empty() {
                window.set_page(Page::Settings);
            }
            window.set_site_url(saved.site_url.into());
            window.set_email(saved.email.into());
            window.set_token_scoped(saved.token_kind == TokenKind::Scoped);
            window.set_has_saved_token(saved.has_token);
        }
        Err(error) => {
            window.set_save_kind(StatusKind::Failure);
            window.set_save_message(format!("Couldn't load your settings. {error}").into());
        }
    }
}

fn show_save_result(window: &AppWindow, result: Result<(), ConnectionError>) {
    match result {
        Ok(()) => {
            // The token is now in the credential store; don't keep it in the UI.
            window.set_token("".into());
            window.set_has_saved_token(true);
            window.set_save_kind(StatusKind::Success);
            window.set_save_message("Saved.".into());
        }
        Err(ConnectionError::Invalid(errors)) => {
            show_field_errors(window, &errors);
            window.set_save_kind(StatusKind::Failure);
            window.set_save_message("Not saved. Fix the fields marked above.".into());
        }
        Err(error) => {
            window.set_save_kind(StatusKind::Failure);
            window.set_save_message(format!("Not saved. {error}").into());
        }
    }
}

fn show_checking(window: &AppWindow) {
    window.set_connection_kind(StatusKind::Pending);
    window.set_connection_message("Checking the connection…".into());
}

fn show_connection_result(window: &AppWindow, result: Result<Option<JiraUser>, ConnectionError>) {
    let (kind, message) = match result {
        Ok(Some(user)) => (
            StatusKind::Success,
            format!("Connected as {}", user.display_name),
        ),
        Ok(None) => (StatusKind::Idle, "Not connected yet.".to_owned()),
        Err(ConnectionError::Invalid(errors)) => {
            show_field_errors(window, &errors);
            (
                StatusKind::Failure,
                "Not connected. Fix the fields marked above.".to_owned(),
            )
        }
        Err(error) => (StatusKind::Failure, format!("Not connected. {error}")),
    };
    window
        .global::<ui::Board>()
        .set_connected(kind == StatusKind::Success);
    window.set_connection_kind(kind);
    window.set_connection_message(message.into());
}

fn show_field_errors(window: &AppWindow, errors: &FieldErrors) {
    window.set_site_error(errors.site_url.clone().unwrap_or_default().into());
    window.set_email_error(errors.email.clone().unwrap_or_default().into());
    window.set_token_error(errors.token.clone().unwrap_or_default().into());
}
