//! Sending queued worklogs to Jira, with retries, without ever creating one twice.
//!
//! Every attempt is recorded before the request goes out. If an attempt's outcome is unknown
//! (a timeout, a dropped connection, a crash mid-send), the next attempt first looks on Jira
//! for a worklog by the same author, at the same start time, with the same duration, and
//! adopts it instead of posting again.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, FixedOffset, Offset, Utc};
use tokio::sync::Notify;

use super::model::Worklog;
use crate::connection::{ConnectionError, SessionProvider, SignedIn};
use crate::jira::{JiraError, WorklogApi, WorklogRequest};
use crate::store::{StoreError, WorklogRepo};
use crate::time::{Clock, jira_started};

/// How close a worklog on Jira must start to ours to be ours (Jira keeps minutes).
const MATCH_WINDOW_SECONDS: i64 = 60;
/// How long the outbox sleeps when nothing is due.
const IDLE_WAIT: StdDuration = StdDuration::from_secs(60);

/// Sends queued worklogs.
pub struct Outbox {
    worklogs: Arc<dyn WorklogRepo>,
    api: Arc<dyn WorklogApi>,
    sessions: Arc<dyn SessionProvider>,
    clock: Arc<dyn Clock>,
    wake: Notify,
}

/// What one attempt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attempt {
    /// Posted, or found already on Jira.
    Done,
    /// Failed; others may still go through.
    Failed,
    /// Failed in a way that will fail the rest too (offline, signed out): stop this round.
    StopRound,
}

impl Outbox {
    /// Creates the outbox.
    pub fn new(
        worklogs: Arc<dyn WorklogRepo>,
        api: Arc<dyn WorklogApi>,
        sessions: Arc<dyn SessionProvider>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            worklogs,
            api,
            sessions,
            clock,
            wake: Notify::new(),
        }
    }

    /// Asks the running loop to send now, for example right after something was queued.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Runs forever: sends what's due, calls `on_change` after each round, then waits for a
    /// wake-up, the next retry time, or a minute.
    pub async fn run(self: Arc<Self>, on_change: impl Fn() + Send + Sync) {
        // Worklogs left as "sending" by a crash go back in the queue (and get checked first).
        let _ = self.worklogs.requeue_interrupted();
        loop {
            let _ = self.send_due().await;
            on_change();
            let wait = self.wait_time().unwrap_or(IDLE_WAIT);
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    /// Sends every worklog that's due now. Returns how many were posted.
    pub async fn send_due(&self) -> Result<usize, StoreError> {
        let mut posted = 0;
        while let Some(worklog) = self.worklogs.claim_next_due(self.clock.now())? {
            match self.attempt(&worklog).await? {
                Attempt::Done => posted += 1,
                Attempt::Failed => {}
                Attempt::StopRound => break,
            }
        }
        Ok(posted)
    }

    /// Makes failed worklogs due now and wakes the loop.
    pub fn retry_failed(&self) -> Result<(), StoreError> {
        self.worklogs.retry_failed(self.clock.now())?;
        self.wake();
        Ok(())
    }

    async fn attempt(&self, worklog: &Worklog) -> Result<Attempt, StoreError> {
        let signed_in = match self.sessions.signed_in().await {
            Ok(signed_in) => signed_in,
            Err(error) => return self.connection_failed(worklog, &error),
        };
        // An earlier attempt may have reached Jira: look before posting again.
        if worklog.attempts > 1 {
            match self.find_on_jira(&signed_in, worklog).await {
                Ok(matches) => {
                    if let Some(jira_id) = self.first_unclaimed(matches)? {
                        return self.posted(worklog, &jira_id);
                    }
                }
                Err(error) => return self.jira_failed(worklog, &error),
            }
        }
        let request = to_request(worklog);
        match self
            .api
            .add_worklog(&signed_in.session, &worklog.content.issue_key, &request)
            .await
        {
            Ok(jira_id) => self.posted(worklog, &jira_id),
            Err(error) => self.jira_failed(worklog, &error),
        }
    }

    async fn find_on_jira(
        &self,
        signed_in: &SignedIn,
        worklog: &Worklog,
    ) -> Result<Vec<String>, JiraError> {
        let started = worklog.content.started;
        let window = Duration::seconds(MATCH_WINDOW_SECONDS);
        let remote = self
            .api
            .worklogs_started_between(
                &signed_in.session,
                &worklog.content.issue_key,
                started - window,
                started + window,
            )
            .await?;
        let me = signed_in.user.account_id.as_str();
        Ok(remote
            .into_iter()
            .filter(|candidate| {
                candidate.author_account_id.as_deref() == Some(me)
                    && candidate.seconds == worklog.content.seconds
                    && (candidate.started.with_timezone(&Utc) - started)
                        .num_seconds()
                        .abs()
                        < MATCH_WINDOW_SECONDS
            })
            .map(|candidate| candidate.id)
            .collect())
    }

    /// The first Jira worklog that no other local worklog has already taken as its own: two
    /// identical entries must each end up with their own worklog on Jira.
    fn first_unclaimed(&self, matches: Vec<String>) -> Result<Option<String>, StoreError> {
        for jira_id in matches {
            if !self.worklogs.has_jira_worklog(&jira_id)? {
                return Ok(Some(jira_id));
            }
        }
        Ok(None)
    }

    fn posted(&self, worklog: &Worklog, jira_id: &str) -> Result<Attempt, StoreError> {
        self.worklogs
            .mark_posted(&worklog.content.id, jira_id, self.clock.now())?;
        Ok(Attempt::Done)
    }

    fn jira_failed(&self, worklog: &Worklog, error: &JiraError) -> Result<Attempt, StoreError> {
        if matches!(error, JiraError::Unauthorized) {
            self.sessions.forget();
        }
        let retry_at = error
            .is_transient()
            .then(|| self.retry_time(worklog.attempts, error));
        self.worklogs
            .mark_failed(&worklog.content.id, &error.to_string(), retry_at)?;
        // Offline, rate-limited or signed out: the rest would fail the same way.
        let stop = error.is_transient() || matches!(error, JiraError::Unauthorized);
        Ok(if stop {
            Attempt::StopRound
        } else {
            Attempt::Failed
        })
    }

    fn connection_failed(
        &self,
        worklog: &Worklog,
        error: &ConnectionError,
    ) -> Result<Attempt, StoreError> {
        let retry_at = match error {
            ConnectionError::Jira(jira) if jira.is_transient() => {
                Some(self.retry_time(worklog.attempts, jira))
            }
            _ => None,
        };
        self.worklogs
            .mark_failed(&worklog.content.id, &error.to_string(), retry_at)?;
        Ok(Attempt::StopRound)
    }

    /// Backoff: 30 s, 1 min, 2 min, 5 min, 10 min, then every 30 min. A longer `Retry-After`
    /// from Jira wins.
    fn retry_time(&self, attempts: i64, error: &JiraError) -> DateTime<Utc> {
        let backoff = match attempts {
            ..=1 => 30,
            2 => 60,
            3 => 120,
            4 => 300,
            5 => 600,
            _ => 1800,
        };
        let asked = match error {
            JiraError::RateLimited {
                retry_after: Some(wait),
            } => i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
            _ => 0,
        };
        self.clock.now() + Duration::seconds(backoff.max(asked))
    }

    fn wait_time(&self) -> Option<StdDuration> {
        let next = self.worklogs.next_retry_at().ok()??;
        let seconds = (next - self.clock.now()).num_seconds().clamp(1, 3600);
        Some(StdDuration::from_secs(u64::try_from(seconds).unwrap_or(60)).min(IDLE_WAIT))
    }
}

fn to_request(worklog: &Worklog) -> WorklogRequest {
    let content = &worklog.content;
    // An offset outside ±24 h can only come from a damaged file; fall back to UTC.
    let offset = FixedOffset::east_opt(content.tz_offset_seconds).unwrap_or(Utc.fix());
    WorklogRequest {
        started: jira_started(content.started, &offset),
        seconds: content.seconds,
        comment: content.comment.clone(),
        estimate: content.estimate,
    }
}
