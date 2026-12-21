//! Talking to Jira Cloud: credentials, the HTTP client and the response models.

pub mod auth;
pub mod client;
pub mod models;

pub use auth::{ApiToken, JiraCredentials, JiraSession, SiteUrl, SiteUrlError, TokenKind};
pub use client::{JiraApi, JiraClientConfig, JiraError, ReqwestJiraClient};
pub use models::JiraUser;

/// Atlassian's page for creating API tokens, linked from the settings screen.
pub const API_TOKEN_PAGE_URL: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";
