//! The credential store, behind a trait. `jtl-platform` implements it with the OS store.

use thiserror::Error;

use crate::jira::ApiToken;

/// What went wrong with the credential store.
#[derive(Debug, Error)]
pub enum SecretError {
    /// The OS credential store couldn't be used at all.
    #[error(
        "The system credential store isn't available ({0}). The API token can't be saved until it is."
    )]
    Unavailable(String),
    /// Reading or writing the token failed.
    #[error("Couldn't read or save the API token in the system credential store ({0}).")]
    Access(String),
}

/// Keeps the Jira API token. The token is never written anywhere else.
pub trait SecretStore: Send + Sync {
    /// Returns the saved token, or `None` if there isn't one.
    fn load_token(&self) -> Result<Option<ApiToken>, SecretError>;

    /// Saves the token, replacing any saved one.
    fn save_token(&self, token: &ApiToken) -> Result<(), SecretError>;
}
