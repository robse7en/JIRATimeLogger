//! [`SecretStore`] on the OS credential store (Windows Credential Manager, macOS Keychain,
//! Secret Service on Linux) through the `keyring` crate.

use jtl_core::jira::ApiToken;
use jtl_core::secrets::{SecretError, SecretStore};
use keyring::{Entry, Error};

/// Keeps the API token in the OS credential store under one service and account name.
pub struct KeyringSecretStore {
    service: String,
    account: String,
}

impl KeyringSecretStore {
    /// Creates a store for the entry `service` / `account`.
    pub fn new(service: impl Into<String>, account: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            account: account.into(),
        }
    }

    fn entry(&self) -> Result<Entry, SecretError> {
        Entry::new(&self.service, &self.account).map_err(|error| match error {
            Error::NoDefaultStore | Error::NoStorageAccess(_) | Error::PlatformFailure(_) => {
                SecretError::Unavailable(error.to_string())
            }
            other => SecretError::Access(other.to_string()),
        })
    }
}

impl SecretStore for KeyringSecretStore {
    fn load_token(&self) -> Result<Option<ApiToken>, SecretError> {
        match self.entry()?.get_password() {
            Ok(value) => Ok(Some(ApiToken::new(value))),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(SecretError::Access(error.to_string())),
        }
    }

    fn save_token(&self, token: &ApiToken) -> Result<(), SecretError> {
        self.entry()?
            .set_password(token.expose())
            .map_err(|error| SecretError::Access(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes to the real OS credential store, so it's opt-in:
    /// `cargo test -p jtl-platform -- --ignored`.
    #[test]
    #[ignore = "uses the real OS credential store"]
    fn a_saved_token_is_read_back_by_a_new_store_instance() {
        // keyring 4 has no in-memory fallback, but prove the token really reached the OS store:
        // a fresh instance must read it back.
        let service = "jira-time-logger-test";
        let account = "persistence-check";
        KeyringSecretStore::new(service, account)
            .save_token(&ApiToken::new("persisted-value"))
            .unwrap();

        let loaded = KeyringSecretStore::new(service, account)
            .load_token()
            .unwrap();
        Entry::new(service, account)
            .unwrap()
            .delete_credential()
            .unwrap();

        assert_eq!(
            loaded.map(|t| t.expose().to_owned()).as_deref(),
            Some("persisted-value")
        );
        assert!(
            KeyringSecretStore::new(service, account)
                .load_token()
                .unwrap()
                .is_none()
        );
    }
}
