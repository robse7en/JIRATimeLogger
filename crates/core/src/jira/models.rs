//! Jira response models.

use serde::Deserialize;

/// The signed-in user, from `GET /rest/api/3/myself`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraUser {
    /// The Atlassian account ID.
    pub account_id: String,
    /// The name Jira shows for the user.
    pub display_name: String,
    /// The account email. Jira hides it when the user's profile visibility settings say so.
    #[serde(default)]
    pub email_address: Option<String>,
}

/// The response of `GET {site}/_edge/tenant_info`.
#[derive(Debug, Deserialize)]
pub(crate) struct TenantInfo {
    /// The site's cloud ID. Treated as opaque text: older sites have IDs that aren't plain UUIDs.
    #[serde(rename = "cloudId")]
    pub(crate) cloud_id: String,
}
