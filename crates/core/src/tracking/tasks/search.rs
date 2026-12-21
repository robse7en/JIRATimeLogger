//! Finding issues to add: by typed key or by text, with the user's own issues first.

use super::{TaskError, TaskService};
use crate::issue_key::{
    IssueKey, assigned_to_me_jql, key_prefix_jql, newest_in_project_jql, search_jql,
};
use crate::jira::{JiraError, JiraSession};
use crate::tracking::model::Task;

/// How many search results to show.
const SEARCH_LIMIT: u32 = 10;

impl TaskService {
    /// Suggestions for a typed key: the issue itself first, then issues whose keys start with
    /// it (`DG-264` finds DG-26442), the user's own first. If the range search fails, the exact
    /// match is still returned; with nothing at all, the exact lookup's error is.
    pub async fn suggest_key(&self, key: &IssueKey) -> Result<Vec<Task>, TaskError> {
        let signed_in = self.sessions.signed_in().await?;
        let session = &signed_in.session;
        let (exact, longer) = tokio::join!(
            self.issues.issue(session, key),
            self.keys_starting_with(session, key)
        );
        let mut found = Vec::new();
        let missing = match exact {
            Ok(task) => {
                found.push(task);
                None
            }
            Err(error) => Some(error),
        };
        found.extend(longer.into_iter().filter(|task| task.key != *key));
        match missing {
            Some(error) if found.is_empty() => Err(error.into()),
            _ => Ok(found),
        }
    }

    /// Issues whose keys start with `key`, capped at the project's newest issue, which Jira
    /// requires. Empty if either search fails: the exact lookup still answers.
    async fn keys_starting_with(&self, session: &JiraSession, key: &IssueKey) -> Vec<Task> {
        let newest = self
            .issues
            .search(session, &newest_in_project_jql(key), 1)
            .await
            .ok()
            .and_then(|tasks| tasks.first().map(|task| task.key.number()));
        let Some(jql) = newest.and_then(|newest| key_prefix_jql(key, newest)) else {
            return Vec::new();
        };
        self.search_mine_first(session, &jql)
            .await
            .unwrap_or_default()
    }

    /// Searches Jira for issues containing `text`, the user's own first.
    pub async fn search(&self, text: &str) -> Result<Vec<Task>, TaskError> {
        let signed_in = self.sessions.signed_in().await?;
        let found = self
            .search_mine_first(&signed_in.session, &search_jql(text))
            .await?;
        Ok(found)
    }

    /// Issues matching `jql`, those assigned to the user first. Both searches run at once; a
    /// failed "mine" search only loses the ordering, and the other's error is returned only
    /// when there's nothing to show.
    async fn search_mine_first(
        &self,
        session: &JiraSession,
        jql: &str,
    ) -> Result<Vec<Task>, JiraError> {
        let mine_jql = assigned_to_me_jql(jql);
        let (mine, all) = tokio::join!(
            self.issues.search(session, &mine_jql, SEARCH_LIMIT),
            self.issues.search(session, jql, SEARCH_LIMIT)
        );
        let mut found = mine.unwrap_or_default();
        match all {
            Ok(all) => {
                let others: Vec<Task> = all
                    .into_iter()
                    .filter(|task| !found.iter().any(|mine| mine.key == task.key))
                    .collect();
                found.extend(others);
            }
            Err(error) if found.is_empty() => return Err(error),
            Err(_) => {}
        }
        found.truncate(SEARCH_LIMIT as usize);
        Ok(found)
    }
}
