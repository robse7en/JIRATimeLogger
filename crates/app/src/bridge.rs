//! Thin glue between the window and the services: read the UI, call a service on the runtime,
//! and map the result back onto the window. No business logic lives here.

use std::sync::Arc;

use jtl_core::connection::{
    ConnectionError, ConnectionForm, ConnectionService, FieldErrors, SavedConnection,
};
use jtl_core::jira::{API_TOKEN_PAGE_URL, ApiToken, JiraUser, TokenKind};
use jtl_platform::UrlOpener;
use slint::{ComponentHandle, Weak};
use tokio::runtime::Handle;

use crate::ui::{AppWindow, Page, StatusKind};

/// What the UI callbacks need.
pub struct Services {
    /// Saves and tests the Jira connection.
    pub connection: Arc<ConnectionService>,
    /// Opens links in the browser.
    pub urls: Arc<dyn UrlOpener>,
    /// The background runtime that all I/O runs on.
    pub runtime: Handle,
}

/// Wires the window's callbacks to the services and loads the saved settings.
pub fn attach(window: &AppWindow, services: Services) {
    let services = Arc::new(services);
    on_save(window, services.clone());
    on_test(window, services.clone());
    on_open_token_page(window, services.clone());
    load_saved(window.as_weak(), services);
}

fn on_save(window: &AppWindow, services: Arc<Services>) {
    let weak = window.as_weak();
    window.on_save_connection(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let form = read_form(&window);
        show_field_errors(&window, &FieldErrors::default());
        window.set_save_kind(StatusKind::Pending);
        window.set_save_message("Saving…".into());

        let connection = services.connection.clone();
        let services = services.clone();
        let weak = weak.clone();
        services.clone().runtime.spawn_blocking(move || {
            let result = connection.save(&form);
            let saved = result.is_ok();
            let _ = weak.upgrade_in_event_loop(move |window| show_save_result(&window, result));
            if saved {
                check_saved_connection(weak, services);
            }
        });
    });
}

fn on_test(window: &AppWindow, services: Arc<Services>) {
    let weak = window.as_weak();
    window.on_test_connection(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let form = read_form(&window);
        show_field_errors(&window, &FieldErrors::default());
        show_checking(&window);

        let connection = services.connection.clone();
        let weak = weak.clone();
        services.runtime.spawn(async move {
            let result = connection.test(&form).await.map(Some);
            let _ =
                weak.upgrade_in_event_loop(move |window| show_connection_result(&window, result));
        });
    });
}

fn on_open_token_page(window: &AppWindow, services: Arc<Services>) {
    let weak = window.as_weak();
    window.on_open_token_page(move || {
        if services.urls.open_url(API_TOKEN_PAGE_URL).is_ok() {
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

fn load_saved(weak: Weak<AppWindow>, services: Arc<Services>) {
    let connection = services.connection.clone();
    services.clone().runtime.spawn_blocking(move || {
        let result = connection.load();
        let _ = weak
            .clone()
            .upgrade_in_event_loop(move |window| show_saved(&window, result));
        check_saved_connection(weak, services);
    });
}

/// Signs in with the saved settings and shows the result.
fn check_saved_connection(weak: Weak<AppWindow>, services: Arc<Services>) {
    let connection = services.connection.clone();
    let _ = weak
        .clone()
        .upgrade_in_event_loop(|window| show_checking(&window));
    services.runtime.spawn(async move {
        let result = connection.test_saved().await;
        let _ = weak.upgrade_in_event_loop(move |window| show_connection_result(&window, result));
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
    window.set_connection_kind(kind);
    window.set_connection_message(message.into());
}

fn show_field_errors(window: &AppWindow, errors: &FieldErrors) {
    window.set_site_error(errors.site_url.clone().unwrap_or_default().into());
    window.set_email_error(errors.email.clone().unwrap_or_default().into());
    window.set_token_error(errors.token.clone().unwrap_or_default().into());
}
