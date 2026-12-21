//! Posting worklogs, and finding them again.

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Utc};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::auth::JiraSession;
use super::client::{JiraError, ReqwestJiraClient, send_json};
use crate::issue_key::IssueKey;
use crate::tracking::model::EstimateAdjustment;

/// One worklog to post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorklogRequest {
    /// Jira's `started` value, with the local offset (`2026-12-21T09:00:00.000+1300`).
    pub started: String,
    /// Time spent, in seconds.
    pub seconds: i64,
    /// Plain-text comment. Empty for none.
    pub comment: String,
    /// What to do to the remaining estimate.
    pub estimate: EstimateAdjustment,
}

/// A worklog that's on Jira.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWorklog {
    /// Jira's worklog ID.
    pub id: String,
    /// The author's account ID.
    pub author_account_id: Option<String>,
    /// When the work started.
    pub started: DateTime<FixedOffset>,
    /// Time spent, in seconds.
    pub seconds: i64,
}

/// Writing and reading worklogs.
#[async_trait]
pub trait WorklogApi: Send + Sync {
    /// Posts a worklog and returns Jira's ID for it
    /// (`POST /rest/api/3/issue/{key}/worklog`).
    async fn add_worklog(
        &self,
        session: &JiraSession,
        key: &IssueKey,
        worklog: &WorklogRequest,
    ) -> Result<String, JiraError>;

    /// The issue's worklogs that started in `from..to`
    /// (`GET /rest/api/3/issue/{key}/worklog`).
    async fn worklogs_started_between(
        &self,
        session: &JiraSession,
        key: &IssueKey,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<RemoteWorklog>, JiraError>;
}

#[async_trait]
impl WorklogApi for ReqwestJiraClient {
    async fn add_worklog(
        &self,
        session: &JiraSession,
        key: &IssueKey,
        worklog: &WorklogRequest,
    ) -> Result<String, JiraError> {
        let request = self
            .request(
                Method::POST,
                session,
                &format!("rest/api/3/issue/{key}/worklog"),
            )?
            .query(&estimate_query(worklog.estimate))
            .json(&body(worklog));
        let created: CreatedBody = send_json(request).await?;
        Ok(created.id)
    }

    async fn worklogs_started_between(
        &self,
        session: &JiraSession,
        key: &IssueKey,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<RemoteWorklog>, JiraError> {
        let request = self
            .request(
                Method::GET,
                session,
                &format!("rest/api/3/issue/{key}/worklog"),
            )?
            .query(&[
                ("startedAfter", from.timestamp_millis().to_string()),
                ("startedBefore", to.timestamp_millis().to_string()),
                ("maxResults", "1000".to_owned()),
            ]);
        let page: WorklogPage = send_json(request).await?;
        Ok(page
            .worklogs
            .into_iter()
            .filter_map(WorklogBody::into_remote)
            .collect())
    }
}

/// `adjustEstimate`, `newEstimate` and `reduceBy` are query parameters, not body fields.
/// Values are sent in minutes, which mean the same on every site (days and weeks depend on the
/// site's working hours).
fn estimate_query(estimate: EstimateAdjustment) -> Vec<(&'static str, String)> {
    let mut query = vec![("adjustEstimate", estimate.mode().to_owned())];
    match estimate {
        EstimateAdjustment::SetTo(seconds) => query.push(("newEstimate", minutes(seconds))),
        EstimateAdjustment::ReduceBy(seconds) => query.push(("reduceBy", minutes(seconds))),
        EstimateAdjustment::Auto | EstimateAdjustment::Leave => {}
    }
    query
}

fn minutes(seconds: i64) -> String {
    format!("{}m", seconds.max(0) / 60)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Body {
    started: String,
    // Never sent together with `timeSpent`.
    time_spent_seconds: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<Value>,
}

fn body(worklog: &WorklogRequest) -> Body {
    let comment = worklog.comment.trim();
    Body {
        started: worklog.started.clone(),
        time_spent_seconds: worklog.seconds,
        comment: (!comment.is_empty()).then(|| adf_document(comment)),
    }
}

/// Jira Cloud v3 takes comments as Atlassian Document Format: one paragraph per line.
pub fn adf_document(text: &str) -> Value {
    let paragraphs: Vec<Value> = text
        .lines()
        .map(|line| {
            if line.trim().is_empty() {
                json!({ "type": "paragraph", "content": [] })
            } else {
                json!({ "type": "paragraph", "content": [{ "type": "text", "text": line }] })
            }
        })
        .collect();
    json!({ "type": "doc", "version": 1, "content": paragraphs })
}

#[derive(Deserialize)]
struct CreatedBody {
    id: String,
}

#[derive(Deserialize)]
struct WorklogPage {
    #[serde(default)]
    worklogs: Vec<WorklogBody>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorklogBody {
    id: String,
    author: Option<AuthorBody>,
    started: String,
    #[serde(default)]
    time_spent_seconds: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthorBody {
    account_id: Option<String>,
}

impl WorklogBody {
    fn into_remote(self) -> Option<RemoteWorklog> {
        let started = DateTime::parse_from_str(&self.started, "%Y-%m-%dT%H:%M:%S%.f%z").ok()?;
        Some(RemoteWorklog {
            id: self.id,
            author_account_id: self.author.and_then(|a| a.account_id),
            started,
            seconds: self.time_spent_seconds,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_comment_line_becomes_a_paragraph() {
        let doc = adf_document("Fixed it\n\nSee PR");
        assert_eq!(doc["type"], "doc");
        assert_eq!(doc["content"].as_array().map(Vec::len), Some(3));
        assert_eq!(doc["content"][2]["content"][0]["text"], "See PR");
    }

    #[test]
    fn an_empty_comment_is_left_out() {
        let request = WorklogRequest {
            started: "2026-12-21T09:00:00.000+1300".into(),
            seconds: 3600,
            comment: "  ".into(),
            estimate: EstimateAdjustment::Auto,
        };
        let json = serde_json::to_value(body(&request)).unwrap_or_default();
        assert!(json.get("comment").is_none());
        assert!(json.get("timeSpent").is_none());
    }

    #[test]
    fn estimate_values_are_sent_in_minutes() {
        assert_eq!(
            estimate_query(EstimateAdjustment::ReduceBy(90 * 60)),
            vec![
                ("adjustEstimate", "manual".to_owned()),
                ("reduceBy", "90m".to_owned())
            ]
        );
        assert_eq!(
            estimate_query(EstimateAdjustment::Leave),
            vec![("adjustEstimate", "leave".to_owned())]
        );
    }
}
