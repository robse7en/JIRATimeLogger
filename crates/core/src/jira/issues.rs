//! Looking up and searching issues.

use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;

use super::auth::JiraSession;
use super::client::{JiraError, ReqwestJiraClient, send_json};
use crate::issue_key::IssueKey;
use crate::tracking::model::{StatusCategory, Task};

/// The fields the task list shows.
const FIELDS: &str = "summary,status,issuetype,project";

/// Reading issues from Jira.
#[async_trait]
pub trait IssueApi: Send + Sync {
    /// One issue's details (`GET /rest/api/3/issue/{key}`).
    async fn issue(&self, session: &JiraSession, key: &IssueKey) -> Result<Task, JiraError>;

    /// Issues matching `jql`, at most `max_results` (`GET /rest/api/3/search/jql`).
    async fn search(
        &self,
        session: &JiraSession,
        jql: &str,
        max_results: u32,
    ) -> Result<Vec<Task>, JiraError>;
}

#[async_trait]
impl IssueApi for ReqwestJiraClient {
    async fn issue(&self, session: &JiraSession, key: &IssueKey) -> Result<Task, JiraError> {
        let request = self
            .request(Method::GET, session, &format!("rest/api/3/issue/{key}"))?
            .query(&[("fields", FIELDS)]);
        let issue: IssueBody = send_json(request).await.map_err(|error| match error {
            // The site was checked when the connection was saved, so a 404 here is the issue.
            JiraError::SiteNotFound => JiraError::IssueNotFound {
                key: key.to_string(),
            },
            other => other,
        })?;
        issue.into_task()
    }

    async fn search(
        &self,
        session: &JiraSession,
        jql: &str,
        max_results: u32,
    ) -> Result<Vec<Task>, JiraError> {
        let request = self
            .request(Method::GET, session, "rest/api/3/search/jql")?
            .query(&[
                ("jql", jql),
                ("fields", FIELDS),
                ("maxResults", &max_results.to_string()),
            ]);
        let page: SearchBody = send_json(request).await?;
        // An issue Jira returns with a key we can't read is skipped, not fatal.
        Ok(page
            .issues
            .into_iter()
            .filter_map(|issue| issue.into_task().ok())
            .collect())
    }
}

#[derive(Debug, Deserialize)]
struct SearchBody {
    #[serde(default)]
    issues: Vec<IssueBody>,
}

#[derive(Debug, Deserialize)]
struct IssueBody {
    key: String,
    fields: IssueFields,
}

#[derive(Debug, Deserialize)]
struct IssueFields {
    #[serde(default)]
    summary: String,
    status: Option<StatusBody>,
    issuetype: Option<NamedBody>,
    project: Option<ProjectBody>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusBody {
    #[serde(default)]
    name: String,
    status_category: Option<CategoryBody>,
}

#[derive(Debug, Deserialize)]
struct CategoryBody {
    #[serde(default)]
    key: String,
}

#[derive(Debug, Deserialize)]
struct NamedBody {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct ProjectBody {
    #[serde(default)]
    key: String,
}

impl IssueBody {
    fn into_task(self) -> Result<Task, JiraError> {
        let key = IssueKey::parse(&self.key).ok_or_else(|| JiraError::Rejected {
            message: format!(
                "it returned an issue key this app can't read ({:?}).",
                self.key
            ),
        })?;
        let fields = self.fields;
        let (status, category) = match fields.status {
            Some(status) => (
                status.name,
                status.status_category.map(|c| c.key).unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        };
        Ok(Task {
            key,
            summary: fields.summary,
            status,
            status_category: StatusCategory::parse(&category),
            project: fields.project.map(|p| p.key).unwrap_or_default(),
            issue_type: fields.issuetype.map(|t| t.name).unwrap_or_default(),
        })
    }
}
