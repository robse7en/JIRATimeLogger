//! Suggestions for a typed key: the issue itself, then the keys that start with it.
//! A fake Jira that answers like the real one: exact lookups by key, search by JQL.
// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use jtl_core::connection::{ConnectionError, SessionProvider, SignedIn};
use jtl_core::issue_key::IssueKey;
use jtl_core::jira::{ApiToken, IssueApi, JiraError, JiraSession, JiraUser};
use jtl_core::store::{SqliteSegmentRepo, SqliteTaskRepo, SqliteWorklogRepo, open_database};
use jtl_core::time::Clock;
use jtl_core::tracking::model::{StatusCategory, Task};
use jtl_core::tracking::tasks::{TaskError, TaskService, TaskServiceDeps};
use tempfile::TempDir;
use url::Url;

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap()
    }
}

struct FakeSessions;

#[async_trait]
impl SessionProvider for FakeSessions {
    async fn signed_in(&self) -> Result<SignedIn, ConnectionError> {
        Ok(SignedIn {
            session: JiraSession::new(
                Url::parse("https://example.atlassian.net/").unwrap(),
                "sam@example.com".into(),
                ApiToken::new("t"),
            ),
            user: JiraUser {
                account_id: "me".into(),
                display_name: "Sam".into(),
                email_address: None,
            },
        })
    }
    fn forget(&self) {}
}

/// A site with a few DG issues, `mine` of them assigned to the user. The key-range search
/// answers with the issues in range, in Jira's order; `refuse_search` makes it fail as a bad
/// query would.
struct FakeIssues {
    keys: Vec<&'static str>,
    mine: Vec<&'static str>,
    refuse_search: bool,
    searched: Mutex<Vec<String>>,
}

fn task(text: &str) -> Task {
    Task {
        key: IssueKey::parse(text).unwrap(),
        summary: format!("Summary of {text}"),
        status: "In Progress".into(),
        status_category: StatusCategory::InProgress,
        project: "DG".into(),
        issue_type: "Task".into(),
    }
}

#[async_trait]
impl IssueApi for FakeIssues {
    async fn issue(&self, _: &JiraSession, key: &IssueKey) -> Result<Task, JiraError> {
        if self.keys.contains(&key.as_str()) {
            return Ok(task(key.as_str()));
        }
        Err(JiraError::IssueNotFound {
            key: key.to_string(),
        })
    }

    async fn search(&self, _: &JiraSession, jql: &str, _: u32) -> Result<Vec<Task>, JiraError> {
        self.searched.lock().unwrap().push(jql.to_owned());
        if jql == "project = DG ORDER BY key DESC" {
            let newest = self.keys.iter().max_by_key(|k| task(k).key.number());
            return Ok(newest.map(|k| task(k)).into_iter().collect());
        }
        if self.refuse_search {
            return Err(JiraError::Rejected {
                message: "the query isn't valid.".into(),
            });
        }
        // Stand in for the range or text query: every key whose number starts with the typed
        // digits, in Jira's (unspecified) order, which can put the exact key anywhere.
        let only_mine = jql.contains("AND assignee = currentUser()");
        Ok(self
            .keys
            .iter()
            .filter(|k| k.starts_with("DG-264"))
            .filter(|k| !only_mine || self.mine.contains(k))
            .map(|k| task(k))
            .collect())
    }
}

struct Harness {
    _dir: TempDir,
    issues: Arc<FakeIssues>,
    tasks: TaskService,
}

fn harness(keys: Vec<&'static str>, mine: Vec<&'static str>, refuse_search: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let db = open_database(&dir.path().join("jtl.db")).unwrap();
    let issues = Arc::new(FakeIssues {
        keys,
        mine,
        refuse_search,
        searched: Mutex::new(Vec::new()),
    });
    let tasks = TaskService::new(TaskServiceDeps {
        tasks: Arc::new(SqliteTaskRepo::new(db.clone())),
        segments: Arc::new(SqliteSegmentRepo::new(db.clone())),
        worklogs: Arc::new(SqliteWorklogRepo::new(db)),
        issues: issues.clone(),
        sessions: Arc::new(FakeSessions),
        clock: Arc::new(FixedClock),
    });
    Harness {
        _dir: dir,
        issues,
        tasks,
    }
}

fn keys(found: &[Task]) -> Vec<&str> {
    found.iter().map(|task| task.key.as_str()).collect()
}

#[tokio::test]
async fn a_partly_typed_key_suggests_the_longer_keys_starting_with_it() {
    // The user types "dg-264" while looking for DG-26442; DG-264 itself also exists.
    let h = harness(
        vec!["DG-26442", "DG-264", "DG-2641", "DG-999"],
        vec![],
        false,
    );

    let found = h
        .tasks
        .suggest_key(&IssueKey::parse("dg-264").unwrap())
        .await
        .unwrap();

    // The exact key comes first, whatever order Jira's search returned, and isn't repeated.
    assert_eq!(keys(&found), ["DG-264", "DG-26442", "DG-2641"]);
    // The range stops at the newest issue, DG-26442: a higher limit makes Jira refuse it all.
    let searched = h.issues.searched.lock().unwrap();
    let ranges = searched
        .iter()
        .find(|jql| jql.contains("key >=") && !jql.contains("assignee"))
        .unwrap();
    assert!(ranges.contains("(key >= DG-26400 AND key <= DG-26442)"));
    assert!(!ranges.contains("DG-26499"));
}

#[tokio::test]
async fn longer_keys_are_suggested_even_when_the_typed_key_does_not_exist() {
    let h = harness(vec!["DG-26442"], vec![], false);

    let found = h
        .tasks
        .suggest_key(&IssueKey::parse("DG-264").unwrap())
        .await
        .unwrap();

    assert_eq!(keys(&found), ["DG-26442"]);
}

#[tokio::test]
async fn the_exact_issue_is_still_suggested_if_jira_refuses_the_range_search() {
    let h = harness(vec!["DG-264", "DG-26442"], vec![], true);

    let found = h
        .tasks
        .suggest_key(&IssueKey::parse("DG-264").unwrap())
        .await
        .unwrap();

    assert_eq!(keys(&found), ["DG-264"]);
}

#[tokio::test]
async fn with_no_match_at_all_the_user_is_told_the_key_does_not_exist() {
    let h = harness(vec!["DG-999"], vec![], false);

    let result = h
        .tasks
        .suggest_key(&IssueKey::parse("DG-264").unwrap())
        .await;

    // The bridge shows this error's message ("Jira has no issue DG-264 that you can see").
    assert!(matches!(
        result,
        Err(TaskError::Jira(JiraError::IssueNotFound { .. }))
    ));
}

#[tokio::test]
async fn issues_assigned_to_me_are_suggested_before_other_peoples() {
    // Of the many keys starting DG-264, the one the user works on is likeliest the one wanted,
    // but Jira's recently-updated order can bury it under other people's issues.
    let h = harness(
        vec!["DG-2641", "DG-2642", "DG-264", "DG-26442"],
        vec!["DG-26442"],
        false,
    );

    let found = h
        .tasks
        .suggest_key(&IssueKey::parse("DG-264").unwrap())
        .await
        .unwrap();

    // An exact match still leads: the user typed that whole key.
    assert_eq!(keys(&found), ["DG-264", "DG-26442", "DG-2641", "DG-2642"]);
}

#[tokio::test]
async fn a_text_search_lists_my_issues_first_without_repeating_them() {
    let h = harness(
        vec!["DG-2641", "DG-2642", "DG-2643"],
        vec!["DG-2643"],
        false,
    );

    let found = h.tasks.search("score deletion").await.unwrap();

    assert_eq!(keys(&found), ["DG-2643", "DG-2641", "DG-2642"]);
}
