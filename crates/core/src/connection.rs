//! Saving the Jira connection settings and testing them.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use thiserror::Error;

use crate::jira::{
    ApiToken, JiraApi, JiraCredentials, JiraError, JiraSession, JiraUser, SiteUrl, TokenKind,
};
use crate::secrets::{SecretError, SecretStore};
use crate::store::{SettingsRepo, StoreError};

/// Setting keys used by [`ConnectionService`].
pub mod keys {
    /// The Jira site URL.
    pub const SITE_URL: &str = "jira.site_url";
    /// The Atlassian account email.
    pub const EMAIL: &str = "jira.email";
    /// `classic` or `scoped`.
    pub const TOKEN_KIND: &str = "jira.token_kind";
}

/// The saved connection, as the settings screen shows it. The token itself is never returned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedConnection {
    /// The site URL, or empty if never saved.
    pub site_url: String,
    /// The account email, or empty if never saved.
    pub email: String,
    /// The token kind.
    pub token_kind: TokenKind,
    /// Whether a token is in the credential store.
    pub has_token: bool,
}

/// What the user entered on the settings screen.
#[derive(Debug, Clone, Default)]
pub struct ConnectionForm {
    /// The site URL as typed.
    pub site_url: String,
    /// The account email as typed.
    pub email: String,
    /// The chosen token kind.
    pub token_kind: TokenKind,
    /// A newly typed token, or `None` to use the saved one.
    pub token: Option<ApiToken>,
}

/// Per-field validation messages, shown next to each field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldErrors {
    /// The problem with the site URL, if any.
    pub site_url: Option<String>,
    /// The problem with the email, if any.
    pub email: Option<String>,
    /// The problem with the token, if any.
    pub token: Option<String>,
}

impl FieldErrors {
    fn is_empty(&self) -> bool {
        self.site_url.is_none() && self.email.is_none() && self.token.is_none()
    }
}

/// Why saving or testing the connection failed.
#[derive(Debug, Error)]
pub enum ConnectionError {
    /// One or more fields are invalid; nothing was saved or sent.
    #[error("Some fields need attention.")]
    Invalid(FieldErrors),
    /// Jira refused or couldn't be reached.
    #[error(transparent)]
    Jira(#[from] JiraError),
    /// The local database failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The credential store failed.
    #[error(transparent)]
    Secret(#[from] SecretError),
    /// The connection hasn't been saved yet.
    #[error("Set up the Jira connection in Settings first.")]
    NotSetUp,
}

/// A session for the saved connection, and the user it signs in as.
#[derive(Debug, Clone)]
pub struct SignedIn {
    /// Where requests go, and how they're signed.
    pub session: JiraSession,
    /// The signed-in user.
    pub user: JiraUser,
}

/// Provides a signed-in session for the saved connection.
#[async_trait]
pub trait SessionProvider: Send + Sync {
    /// Signs in with the saved connection, reusing the last session while it works.
    async fn signed_in(&self) -> Result<SignedIn, ConnectionError>;

    /// Drops the cached session, for example after Jira stops accepting it.
    fn forget(&self);
}

/// Saves and tests the Jira connection settings.
pub struct ConnectionService {
    settings: Arc<dyn SettingsRepo>,
    secrets: Arc<dyn SecretStore>,
    jira: Arc<dyn JiraApi>,
    // Signing in with a scoped token costs a cloud ID lookup and a /myself call; keep the result.
    cached: Mutex<Option<SignedIn>>,
}

impl ConnectionService {
    /// Creates the service.
    pub fn new(
        settings: Arc<dyn SettingsRepo>,
        secrets: Arc<dyn SecretStore>,
        jira: Arc<dyn JiraApi>,
    ) -> Self {
        Self {
            settings,
            secrets,
            jira,
            cached: Mutex::new(None),
        }
    }

    /// Returns the saved connection settings.
    pub fn load(&self) -> Result<SavedConnection, ConnectionError> {
        let token_kind = self
            .settings
            .get(keys::TOKEN_KIND)?
            .and_then(|value| TokenKind::parse(&value))
            .unwrap_or_default();
        Ok(SavedConnection {
            site_url: self.settings.get(keys::SITE_URL)?.unwrap_or_default(),
            email: self.settings.get(keys::EMAIL)?.unwrap_or_default(),
            token_kind,
            has_token: self.secrets.load_token()?.is_some(),
        })
    }

    /// Validates and saves the form. A new token goes to the credential store only.
    ///
    /// Nothing is saved if any field is invalid.
    pub fn save(&self, form: &ConnectionForm) -> Result<(), ConnectionError> {
        let credentials = self.validate(form)?;
        // The token first: if the credential store fails, the settings stay as they were.
        if let Some(token) = &form.token {
            self.secrets.save_token(token)?;
        }
        self.settings.set_many(&[
            (keys::SITE_URL, credentials.site.as_str()),
            (keys::EMAIL, &credentials.email),
            (keys::TOKEN_KIND, credentials.kind.as_str()),
        ])?;
        self.forget();
        Ok(())
    }

    /// Signs in with the form's values (using the saved token if none was typed) and returns
    /// the user. Nothing is saved, so a new token can be tried before saving it.
    pub async fn test(&self, form: &ConnectionForm) -> Result<JiraUser, ConnectionError> {
        let credentials = self.validate(form)?;
        let session = self.jira.connect(&credentials).await?;
        Ok(self.jira.myself(&session).await?)
    }

    /// Signs in with the saved settings. Returns `None`, without calling Jira, if the
    /// connection hasn't been set up yet.
    pub async fn test_saved(&self) -> Result<Option<JiraUser>, ConnectionError> {
        if self.saved_form()?.is_none() {
            return Ok(None);
        }
        self.forget();
        self.signed_in().await.map(|signed_in| Some(signed_in.user))
    }
}

#[async_trait]
impl SessionProvider for ConnectionService {
    async fn signed_in(&self) -> Result<SignedIn, ConnectionError> {
        if let Some(cached) = self
            .cached
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Ok(cached);
        }
        let form = self.saved_form()?.ok_or(ConnectionError::NotSetUp)?;
        let credentials = self.validate(&form)?;
        let session = self.jira.connect(&credentials).await?;
        let user = self.jira.myself(&session).await?;
        let signed_in = SignedIn { session, user };
        *self.cached.lock().unwrap_or_else(PoisonError::into_inner) = Some(signed_in.clone());
        Ok(signed_in)
    }

    fn forget(&self) {
        *self.cached.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl ConnectionService {
    fn saved_form(&self) -> Result<Option<ConnectionForm>, ConnectionError> {
        let saved = self.load()?;
        if saved.site_url.is_empty() || !saved.has_token {
            return Ok(None);
        }
        Ok(Some(ConnectionForm {
            site_url: saved.site_url,
            email: saved.email,
            token_kind: saved.token_kind,
            token: None,
        }))
    }

    fn validate(&self, form: &ConnectionForm) -> Result<JiraCredentials, ConnectionError> {
        let mut errors = FieldErrors::default();
        let site = SiteUrl::parse(&form.site_url)
            .map_err(|error| errors.site_url = Some(error.to_string()))
            .ok();
        let email = form.email.trim().to_owned();
        if !looks_like_email(&email) {
            errors.email = Some("Enter the email address of your Atlassian account.".to_owned());
        }
        let token = match &form.token {
            Some(token) => Some(token.clone()),
            None => self.secrets.load_token()?,
        };
        if token.is_none() {
            errors.token = Some("Enter your API token.".to_owned());
        }
        match (site, token) {
            (Some(site), Some(token)) if errors.is_empty() => Ok(JiraCredentials {
                site,
                email,
                token,
                kind: form.token_kind,
            }),
            _ => Err(ConnectionError::Invalid(errors)),
        }
    }
}

/// A light check that catches typos (a missing `@` or domain); Jira does the real validation.
fn looks_like_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_check_catches_common_typos() {
        assert!(looks_like_email("sam@example.com"));
        assert!(!looks_like_email("sam.example.com"));
        assert!(!looks_like_email("@example.com"));
        assert!(!looks_like_email("sam@example"));
        assert!(!looks_like_email("sam@example."));
    }
}
