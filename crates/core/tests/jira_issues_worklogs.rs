//! Issue lookup, search and worklog calls against a mock server.
// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use chrono::{TimeZone, Utc};
use jtl_core::issue_key::IssueKey;
use jtl_core::jira::{
    ApiToken, IssueApi, JiraClientConfig, JiraError, JiraSession, ReqwestJiraClient, WorklogApi,
    WorklogRequest,
};
use jtl_core::tracking::model::{EstimateAdjustment, StatusCategory};
use serde_json::json;
use url::Url;
use wiremock::matchers::{body_partial_json, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn client(timeout: Duration) -> ReqwestJiraClient {
    ReqwestJiraClient::new(JiraClientConfig {
        gateway_base: Url::parse("https://api.atlassian.com/").unwrap(),
        timeout,
    })
    .unwrap()
}

fn session(server: &MockServer) -> JiraSession {
    JiraSession::new(
        Url::parse(&format!("{}/", server.uri())).unwrap(),
        "sam@example.com".into(),
        ApiToken::new("test-token"),
    )
}

fn key(text: &str) -> IssueKey {
    IssueKey::parse(text).unwrap()
}

fn issue_body(key: &str) -> serde_json::Value {
    json!({
        "key": key,
        "fields": {
            "summary": "Checkout fails with a coupon",
            "status": { "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
            "issuetype": { "name": "Bug" },
            "project": { "key": "WEB" }
        }
    })
}

fn request(estimate: EstimateAdjustment, comment: &str) -> WorklogRequest {
    WorklogRequest {
        started: "2026-12-21T09:00:00.000+1300".into(),
        seconds: 5400,
        comment: comment.into(),
        estimate,
    }
}

#[tokio::test]
async fn an_issue_is_read_into_a_task() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/issue/WEB-482"))
        .and(query_param("fields", "summary,status,issuetype,project"))
        .respond_with(ResponseTemplate::new(200).set_body_json(issue_body("WEB-482")))
        .mount(&server)
        .await;

    let task = client(Duration::from_secs(5))
        .issue(&session(&server), &key("WEB-482"))
        .await
        .unwrap();

    assert_eq!(task.key.as_str(), "WEB-482");
    assert_eq!(task.status, "In Progress");
    assert_eq!(task.status_category, StatusCategory::InProgress);
    assert_eq!(task.project, "WEB");
    assert_eq!(task.issue_type, "Bug");
}

#[tokio::test]
async fn a_missing_issue_says_which_key() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/issue/WEB-999"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let error = client(Duration::from_secs(5))
        .issue(&session(&server), &key("WEB-999"))
        .await
        .unwrap_err();

    assert!(matches!(error, JiraError::IssueNotFound { ref key } if key == "WEB-999"));
    assert!(error.to_string().contains("WEB-999"));
}

#[tokio::test]
async fn search_uses_the_new_jql_endpoint() {
    let server = MockServer::start().await;
    // The old /rest/api/3/search has been removed by Atlassian.
    Mock::given(method("GET"))
        .and(path("/rest/api/3/search/jql"))
        .and(query_param(
            "jql",
            "text ~ \"coupon\" ORDER BY updated DESC",
        ))
        .and(query_param("maxResults", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issues": [issue_body("WEB-482"), issue_body("WEB-475")],
            "isLast": true
        })))
        .mount(&server)
        .await;

    let found = client(Duration::from_secs(5))
        .search(
            &session(&server),
            "text ~ \"coupon\" ORDER BY updated DESC",
            10,
        )
        .await
        .unwrap();

    assert_eq!(found.len(), 2);
    assert_eq!(found[1].key.as_str(), "WEB-475");
}

#[tokio::test]
async fn a_worklog_is_posted_with_seconds_offset_and_an_adf_comment() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/api/3/issue/WEB-482/worklog"))
        .and(query_param("adjustEstimate", "new"))
        .and(query_param("newEstimate", "120m"))
        .and(body_partial_json(json!({
            "started": "2026-12-21T09:00:00.000+1300",
            "timeSpentSeconds": 5400,
            "comment": { "type": "doc", "version": 1 }
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": "10042" })))
        .expect(1)
        .mount(&server)
        .await;

    let id = client(Duration::from_secs(5))
        .add_worklog(
            &session(&server),
            &key("WEB-482"),
            &request(EstimateAdjustment::SetTo(2 * 3600), "Fixed the coupon bug"),
        )
        .await
        .unwrap();

    assert_eq!(id, "10042");
}

#[tokio::test]
async fn the_worklog_body_never_has_time_spent_text() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/api/3/issue/WEB-482/worklog"))
        .respond_with(|request: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            // Jira rejects timeSpent together with timeSpentSeconds.
            if body.get("timeSpent").is_some() || body.get("comment").is_some() {
                ResponseTemplate::new(400)
            } else {
                ResponseTemplate::new(201).set_body_json(json!({ "id": "1" }))
            }
        })
        .mount(&server)
        .await;

    let result = client(Duration::from_secs(5))
        .add_worklog(
            &session(&server),
            &key("WEB-482"),
            &request(EstimateAdjustment::Auto, ""),
        )
        .await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn a_refused_worklog_shows_jiras_reason_and_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/api/3/issue/WEB-482/worklog"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "errorMessages": [],
            "errors": { "timeLogged": "You must enable time tracking to log work." }
        })))
        .mount(&server)
        .await;

    let error = client(Duration::from_secs(5))
        .add_worklog(
            &session(&server),
            &key("WEB-482"),
            &request(EstimateAdjustment::Auto, ""),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("enable time tracking"));
    assert!(!error.is_transient());
    assert!(!error.outcome_unknown());
}

#[tokio::test]
async fn a_post_that_times_out_might_have_reached_jira() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/rest/api/3/issue/WEB-482/worklog"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(json!({ "id": "1" }))
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&server)
        .await;

    let error = client(Duration::from_millis(200))
        .add_worklog(
            &session(&server),
            &key("WEB-482"),
            &request(EstimateAdjustment::Auto, ""),
        )
        .await
        .unwrap_err();

    // The outbox must look for this worklog on Jira before sending it again.
    assert!(error.outcome_unknown());
}

#[tokio::test]
async fn worklogs_are_listed_by_start_time_window() {
    let server = MockServer::start().await;
    let from = Utc.with_ymd_and_hms(2026, 12, 20, 19, 59, 0).unwrap();
    let to = Utc.with_ymd_and_hms(2026, 12, 20, 20, 1, 0).unwrap();
    Mock::given(method("GET"))
        .and(path("/rest/api/3/issue/WEB-482/worklog"))
        .and(query_param(
            "startedAfter",
            from.timestamp_millis().to_string(),
        ))
        .and(query_param(
            "startedBefore",
            to.timestamp_millis().to_string(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "worklogs": [{
                "id": "10042",
                "author": { "accountId": "abc" },
                "started": "2026-12-21T09:00:00.000+1300",
                "timeSpentSeconds": 5400
            }]
        })))
        .mount(&server)
        .await;

    let found = client(Duration::from_secs(5))
        .worklogs_started_between(&session(&server), &key("WEB-482"), from, to)
        .await
        .unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].author_account_id.as_deref(), Some("abc"));
    assert_eq!(
        found[0].started.with_timezone(&Utc),
        Utc.with_ymd_and_hms(2026, 12, 20, 20, 0, 0).unwrap()
    );
}
