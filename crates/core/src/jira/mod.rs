//! Talking to Jira Cloud: credentials, the HTTP client and the response models.

pub mod auth;
pub mod client;
pub mod issues;
pub mod models;
pub mod worklogs;

pub use auth::{ApiToken, JiraCredentials, JiraSession, SiteUrl, SiteUrlError, TokenKind};
pub use client::{JiraApi, JiraClientConfig, JiraError, ReqwestJiraClient};
pub use issues::IssueApi;
pub use models::JiraUser;
pub use worklogs::{RemoteWorklog, WorklogApi, WorklogRequest, adf_document};

/// Atlassian's page for creating API tokens, linked from the settings screen.
pub const API_TOKEN_PAGE_URL: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";
