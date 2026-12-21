//! Domain logic, Jira client and storage for JIRA Time Logger.
//!
//! This crate has no UI or OS dependencies. OS integrations such as the credential store are
//! reached through traits defined here ([`secrets::SecretStore`]) and implemented in
//! `jtl-platform`.
#![warn(missing_docs)]

pub mod connection;
pub mod issue_key;
pub mod jira;
pub mod secrets;
pub mod store;
pub mod time;
pub mod tracking;
