//! OS integration for JIRA Time Logger.
//!
//! Each integration implements a trait, so the logic that uses it can be tested with a fake.
#![warn(missing_docs)]

mod browser;
mod secrets;
mod single_instance;

pub use browser::{SystemUrlOpener, UrlOpener};
pub use secrets::KeyringSecretStore;
pub use single_instance::{Claim, LocalSocketInstance, SingleInstance};
