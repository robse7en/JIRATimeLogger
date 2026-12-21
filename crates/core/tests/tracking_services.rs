//! Timers, posting and the outbox, on a real database with a fake clock and a fake Jira.
// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Pacific::Auckland;
use jtl_core::connection::{ConnectionError, SessionProvider, SignedIn};
use jtl_core::issue_key::IssueKey;
use jtl_core::jira::{
    ApiToken, IssueApi, JiraError, JiraSession, JiraUser, RemoteWorklog, WorklogApi, WorklogRequest,
};
use jtl_core::store::{
    SegmentRepo, SqliteSegmentRepo, SqliteSettingsRepo, SqliteTaskRepo, SqliteWorklogRepo,
    TaskRepo, WorklogRepo, open_database,
};
use jtl_core::time::{Clock, local_to_utc};
use jtl_core::tracking::model::{SegmentOrigin, StatusCategory, Task, TimerMode, WorklogState};
use jtl_core::tracking::outbox::Outbox;
use jtl_core::tracking::posting::{ManualEntry, PostError, PostOptions, PostService};
use jtl_core::tracking::tasks::{TaskError, TaskService, TaskServiceDeps};
use jtl_core::tracking::timer::{RecoveryChoice, TimerError, TimerService};
use tempfile::TempDir;
use url::Url;

// ---- fakes -------------------------------------------------------------------------------

struct FakeClock(Mutex<DateTime<Utc>>);

impl FakeClock {
    fn set(&self, at: DateTime<Utc>) {
        *self.0.lock().unwrap() = at;
    }
    fn advance(&self, minutes: i64) {
        let mut now = self.0.lock().unwrap();
        *now += Duration::minutes(minutes);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

const ME: &str = "my-account";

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
                account_id: ME.into(),
                display_name: "Sam".into(),
                email_address: None,
            },
        })
    }
    fn forget(&self) {}
}

/// What the fake Jira does with the next POST.
#[derive(Clone, Copy)]
enum PostBehaviour {
    Accept,
    /// Jira saves the worklog but the reply is lost.
    SaveThenTimeOut,
    Offline,
    Refuse,
}

struct FakeJira {
    behaviour: Mutex<PostBehaviour>,
    /// Worklogs Jira has saved.
    saved: Mutex<Vec<(String, WorklogRequest)>>,
}

impl FakeJira {
    fn new(behaviour: PostBehaviour) -> Self {
        Self {
            behaviour: Mutex::new(behaviour),
            saved: Mutex::new(Vec::new()),
        }
    }
    fn behave(&self, behaviour: PostBehaviour) {
        *self.behaviour.lock().unwrap() = behaviour;
    }
    fn saved_count(&self) -> usize {
        self.saved.lock().unwrap().len()
    }
}

#[async_trait]
impl WorklogApi for FakeJira {
    async fn add_worklog(
        &self,
        _session: &JiraSession,
        key: &IssueKey,
        worklog: &WorklogRequest,
    ) -> Result<String, JiraError> {
        let behaviour = *self.behaviour.lock().unwrap();
        let save = || {
            let mut saved = self.saved.lock().unwrap();
            saved.push((key.to_string(), worklog.clone()));
            saved.len().to_string()
        };
        match behaviour {
            PostBehaviour::Accept => Ok(save()),
            PostBehaviour::SaveThenTimeOut => {
                save();
                Err(JiraError::Timeout)
            }
            PostBehaviour::Offline => Err(JiraError::Timeout),
            PostBehaviour::Refuse => Err(JiraError::Rejected {
                message: "You must enable time tracking to log work.".into(),
            }),
        }
    }

    async fn worklogs_started_between(
        &self,
        _session: &JiraSession,
        key: &IssueKey,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<RemoteWorklog>, JiraError> {
        if matches!(*self.behaviour.lock().unwrap(), PostBehaviour::Offline) {
            return Err(JiraError::Timeout);
        }
        let saved = self.saved.lock().unwrap();
        Ok(saved
            .iter()
            .enumerate()
            .filter(|(_, (k, _))| k == key.as_str())
            .filter_map(|(i, (_, w))| {
                let started =
                    DateTime::parse_from_str(&w.started, "%Y-%m-%dT%H:%M:%S%.f%z").unwrap();
                let utc = started.with_timezone(&Utc);
                (utc >= from && utc < to).then(|| RemoteWorklog {
                    id: (i + 1).to_string(),
                    author_account_id: Some(ME.into()),
                    started,
                    seconds: w.seconds,
                })
            })
            .collect())
    }
}

// ---- fixture -----------------------------------------------------------------------------

struct App {
    _dir: TempDir,
    clock: Arc<FakeClock>,
    tasks: Arc<SqliteTaskRepo>,
    segments: Arc<SqliteSegmentRepo>,
    worklogs: Arc<SqliteWorklogRepo>,
    timers: TimerService,
    posting: PostService,
}

/// Local time in Auckland on 21 December 2026 (UTC+13).
fn local(hour: u32, minute: u32) -> DateTime<Utc> {
    local_on(21, hour, minute)
}

fn local_on(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    local_to_utc(
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap(),
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap(),
        &Auckland,
    )
}

fn key(text: &str) -> IssueKey {
    IssueKey::parse(text).unwrap()
}

fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let db = open_database(&dir.path().join("jtl.db")).unwrap();
    let clock = Arc::new(FakeClock(Mutex::new(local(9, 0))));
    let tasks = Arc::new(SqliteTaskRepo::new(db.clone()));
    let segments = Arc::new(SqliteSegmentRepo::new(db.clone()));
    let worklogs = Arc::new(SqliteWorklogRepo::new(db.clone()));
    let settings = Arc::new(SqliteSettingsRepo::new(db));
    for issue in ["WEB-1", "WEB-2", "WEB-3"] {
        tasks
            .upsert(
                &Task {
                    key: key(issue),
                    summary: issue.into(),
                    status: "In Progress".into(),
                    status_category: StatusCategory::InProgress,
                    project: "WEB".into(),
                    issue_type: "Task".into(),
                },
                Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap(),
            )
            .unwrap();
    }
    App {
        timers: TimerService::new(segments.clone(), tasks.clone(), settings, clock.clone()),
        tasks,
        posting: PostService::new(segments.clone(), worklogs.clone(), clock.clone()),
        clock,
        segments,
        worklogs,
        _dir: dir,
    }
}

fn outbox(app: &App, jira: &Arc<FakeJira>) -> Outbox {
    Outbox::new(
        app.worklogs.clone(),
        jira.clone(),
        Arc::new(FakeSessions),
        app.clock.clone(),
    )
}

fn running_keys(app: &App) -> Vec<String> {
    app.timers
        .running()
        .unwrap()
        .into_iter()
        .map(|s| s.issue_key.to_string())
        .collect()
}

fn all_worklogs(app: &App) -> Vec<jtl_core::tracking::model::Worklog> {
    app.worklogs
        .started_between(local_on(1, 0, 0), local_on(31, 0, 0))
        .unwrap()
}

// ---- timers ------------------------------------------------------------------------------

#[test]
fn in_single_mode_starting_a_timer_stops_the_running_one_at_the_same_instant() {
    let app = app();
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.advance(30);

    app.timers.start(&key("WEB-2")).unwrap();

    assert_eq!(running_keys(&app), ["WEB-2"]);
    let web1 = app.segments.unposted_for(&key("WEB-1")).unwrap();
    // No gap and no overlap: WEB-1 ends exactly when WEB-2 starts.
    assert_eq!(web1[0].end, Some(local(9, 30)));
    let web2 = app.segments.unposted_for(&key("WEB-2")).unwrap();
    assert_eq!(web2[0].start, local(9, 30));
}

#[test]
fn in_multiple_mode_timers_run_side_by_side() {
    let app = app();
    app.timers.set_mode(TimerMode::Multiple).unwrap();

    app.timers.start(&key("WEB-1")).unwrap();
    app.timers.start(&key("WEB-2")).unwrap();

    assert_eq!(running_keys(&app), ["WEB-1", "WEB-2"]);
}

#[test]
fn switching_to_single_mode_never_stops_a_timer_on_its_own() {
    let app = app();
    app.timers.set_mode(TimerMode::Multiple).unwrap();
    app.timers.start(&key("WEB-1")).unwrap();
    app.timers.start(&key("WEB-2")).unwrap();

    let result = app.timers.set_mode(TimerMode::Single);

    assert!(matches!(
        result,
        Err(TimerError::TooManyRunning { running: 2 })
    ));
    assert_eq!(app.timers.mode().unwrap(), TimerMode::Multiple);
    assert_eq!(
        running_keys(&app).len(),
        2,
        "both timers must keep their time"
    );
}

#[test]
fn quit_stops_every_timer_so_nothing_looks_interrupted_next_time() {
    let app = app();
    app.timers.set_mode(TimerMode::Multiple).unwrap();
    app.timers.start(&key("WEB-1")).unwrap();
    app.timers.start(&key("WEB-2")).unwrap();
    app.clock.advance(10);

    assert_eq!(app.timers.stop_all().unwrap(), 2);

    assert!(app.timers.interrupted().unwrap().is_none());
}

#[test]
fn after_a_crash_the_timer_can_stop_when_the_app_was_last_seen() {
    let app = app();
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.set(local(14, 5));
    app.timers.heartbeat().unwrap();
    // The app is killed; it's started again the next morning.
    app.clock.set(local_on(22, 8, 30));

    let interruption = app.timers.interrupted().unwrap().unwrap();
    assert_eq!(interruption.last_alive, Some(local(14, 5)));
    app.timers
        .recover(&interruption, RecoveryChoice::StopAtLastAlive)
        .unwrap();

    let segments = app.segments.unposted_for(&key("WEB-1")).unwrap();
    assert_eq!(
        segments[0].end,
        Some(local(14, 5)),
        "the night isn't counted"
    );
    assert!(app.timers.running().unwrap().is_empty());
}

#[test]
fn after_a_crash_the_timer_can_keep_running() {
    let app = app();
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.advance(5);
    app.timers.heartbeat().unwrap();

    let interruption = app.timers.interrupted().unwrap().unwrap();
    app.timers
        .recover(&interruption, RecoveryChoice::KeepRunning)
        .unwrap();

    assert_eq!(running_keys(&app), ["WEB-1"]);
}

// ---- posting -----------------------------------------------------------------------------

#[test]
fn posting_a_timer_stops_it_and_queues_its_time_once() {
    let app = app();
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.advance(42);

    let ids = app
        .posting
        .post_timer(&key("WEB-1"), &PostOptions::default(), &Auckland)
        .unwrap();

    assert_eq!(ids.len(), 1);
    assert!(app.timers.running().unwrap().is_empty());
    let worklogs = all_worklogs(&app);
    assert_eq!(worklogs[0].content.seconds, 42 * 60);
    assert_eq!(worklogs[0].content.started, local(9, 0));
    assert_eq!(worklogs[0].content.tz_offset_seconds, 13 * 3600);

    // Posting again finds nothing left: the same time can't be queued twice.
    let again = app
        .posting
        .post_timer(&key("WEB-1"), &PostOptions::default(), &Auckland);
    assert!(matches!(again, Err(PostError::NothingToPost { .. })));
    assert_eq!(all_worklogs(&app).len(), 1);
}

#[test]
fn a_timer_past_midnight_becomes_one_worklog_per_day() {
    let app = app();
    app.clock.set(local(22, 0));
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.set(local_on(22, 1, 30));

    app.posting
        .post_timer(&key("WEB-1"), &PostOptions::default(), &Auckland)
        .unwrap();

    let worklogs = all_worklogs(&app);
    assert_eq!(worklogs.len(), 2);
    assert_eq!(worklogs[0].content.started, local(22, 0));
    assert_eq!(worklogs[0].content.seconds, 2 * 3600);
    assert_eq!(worklogs[1].content.started, local_on(22, 0, 0));
    assert_eq!(worklogs[1].content.seconds, 90 * 60);
}

#[test]
fn the_draft_shows_a_midnight_timer_on_both_days() {
    let app = app();
    app.clock.set(local(23, 0));
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.set(local_on(22, 0, 30));

    let draft = app.posting.timer_draft(&key("WEB-1"), &Auckland).unwrap();

    assert!(draft.running);
    assert_eq!(draft.days.len(), 2);
    assert_eq!(draft.seconds(), 90 * 60);
}

#[test]
fn a_changed_duration_replaces_the_timer_time() {
    let app = app();
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.advance(50);
    let options = PostOptions {
        seconds: Some(45 * 60),
        comment: "  Code review  ".into(),
        ..PostOptions::default()
    };

    app.posting
        .post_timer(&key("WEB-1"), &options, &Auckland)
        .unwrap();

    let worklog = &all_worklogs(&app)[0];
    assert_eq!(worklog.content.seconds, 45 * 60);
    assert_eq!(worklog.content.comment, "Code review");
    assert!(app.segments.unposted_for(&key("WEB-1")).unwrap().is_empty());
}

#[test]
fn under_a_minute_cannot_be_posted_and_stays_unposted() {
    let app = app();
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.set(local(9, 0) + Duration::seconds(20));

    let result = app
        .posting
        .post_timer(&key("WEB-1"), &PostOptions::default(), &Auckland);

    assert!(matches!(result, Err(PostError::TooShort)));
    assert_eq!(app.segments.unposted_for(&key("WEB-1")).unwrap().len(), 1);
}

#[test]
fn seconds_of_timer_time_can_be_posted_with_a_chosen_duration_at_their_real_start() {
    // Found running the app: a 5-second timer posted as 15 minutes got a start time of
    // year -262143, which then blocked the outbox.
    let app = app();
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.set(local(9, 0) + Duration::seconds(5));
    let options = PostOptions {
        seconds: Some(15 * 60),
        ..PostOptions::default()
    };

    app.posting
        .post_timer(&key("WEB-1"), &options, &Auckland)
        .unwrap();

    let worklog = &all_worklogs(&app)[0];
    assert_eq!(worklog.content.started, local(9, 0));
    assert_eq!(worklog.content.seconds, 15 * 60);
    assert_eq!(worklog.content.tz_offset_seconds, 13 * 3600);
}

#[test]
fn a_manual_entry_for_another_day_uses_that_days_offset() {
    let app = app();
    let entry = ManualEntry {
        key: key("WEB-2"),
        // A winter day: New Zealand standard time, +12:00.
        date: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
        start: NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        seconds: 90 * 60,
        options: PostOptions::default(),
        post: true,
    };

    app.posting.add_manual(&entry, &Auckland).unwrap();

    let july = app
        .worklogs
        .started_between(
            Utc.with_ymd_and_hms(2026, 6, 30, 0, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 7, 2, 0, 0, 0).unwrap(),
        )
        .unwrap();
    assert_eq!(july.len(), 1);
    assert_eq!(july[0].content.tz_offset_seconds, 12 * 3600);
    assert_eq!(july[0].content.seconds, 90 * 60);
}

#[test]
fn a_manual_draft_is_kept_as_unposted_time() {
    let app = app();
    let entry = ManualEntry {
        key: key("WEB-2"),
        date: NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(),
        start: NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        seconds: 30 * 60,
        options: PostOptions::default(),
        post: false,
    };

    assert!(app.posting.add_manual(&entry, &Auckland).unwrap().is_none());

    assert!(all_worklogs(&app).is_empty());
    assert_eq!(app.segments.unposted_for(&key("WEB-2")).unwrap().len(), 1);
}

// ---- outbox ------------------------------------------------------------------------------

fn queue_one(app: &App) {
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.advance(60);
    app.posting
        .post_timer(&key("WEB-1"), &PostOptions::default(), &Auckland)
        .unwrap();
}

#[tokio::test]
async fn a_queued_worklog_is_posted_with_the_local_offset() {
    let app = app();
    let jira = Arc::new(FakeJira::new(PostBehaviour::Accept));
    queue_one(&app);

    assert_eq!(outbox(&app, &jira).send_due().await.unwrap(), 1);

    let saved = jira.saved.lock().unwrap().clone();
    assert_eq!(saved[0].1.started, "2026-12-21T09:00:00.000+1300");
    assert_eq!(saved[0].1.seconds, 3600);
    assert_eq!(all_worklogs(&app)[0].state, WorklogState::Posted);
}

#[tokio::test]
async fn a_lost_reply_is_not_posted_twice() {
    let app = app();
    let jira = Arc::new(FakeJira::new(PostBehaviour::SaveThenTimeOut));
    queue_one(&app);
    let outbox = outbox(&app, &jira);

    // Jira saved it, but the reply never arrived.
    outbox.send_due().await.unwrap();
    assert_eq!(all_worklogs(&app)[0].state, WorklogState::Failed);

    // The retry finds the worklog already on Jira and adopts it.
    jira.behave(PostBehaviour::Accept);
    app.clock.advance(5);
    outbox.send_due().await.unwrap();

    assert_eq!(jira.saved_count(), 1, "Jira must have exactly one worklog");
    let worklog = &all_worklogs(&app)[0];
    assert_eq!(worklog.state, WorklogState::Posted);
    assert_eq!(worklog.jira_worklog_id.as_deref(), Some("1"));
}

#[tokio::test]
async fn the_running_outbox_sends_each_new_worklog_when_woken() {
    let app = app();
    let jira = Arc::new(FakeJira::new(PostBehaviour::Accept));
    let outbox = Arc::new(outbox(&app, &jira));
    tokio::spawn(outbox.clone().run(|| {}));

    for expected in 1..=2 {
        app.clock.advance(5);
        queue_one(&app);
        outbox.wake();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while jira.saved_count() < expected && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            jira.saved_count(),
            expected,
            "worklog {expected} wasn't sent"
        );
    }
}

#[tokio::test]
async fn offline_posts_wait_and_go_through_later() {
    let app = app();
    let jira = Arc::new(FakeJira::new(PostBehaviour::Offline));
    queue_one(&app);
    let outbox = outbox(&app, &jira);

    outbox.send_due().await.unwrap();
    let failed = &all_worklogs(&app)[0];
    assert_eq!(failed.state, WorklogState::Failed);
    assert!(
        failed.next_attempt_at.is_some(),
        "an offline failure retries by itself"
    );

    // Not before its retry time...
    jira.behave(PostBehaviour::Accept);
    assert_eq!(outbox.send_due().await.unwrap(), 0);
    // ...but after it.
    app.clock.advance(1);
    assert_eq!(outbox.send_due().await.unwrap(), 1);
    assert_eq!(jira.saved_count(), 1);
}

#[tokio::test]
async fn two_identical_entries_each_get_their_own_worklog() {
    // A retry looks on Jira for its own earlier attempt. It must not take the worklog that an
    // identical entry already posted, or that entry's time never reaches Jira.
    let app = app();
    let jira = Arc::new(FakeJira::new(PostBehaviour::Accept));
    let outbox = outbox(&app, &jira);
    let entry = ManualEntry {
        key: key("WEB-2"),
        date: NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(),
        start: NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        seconds: 30 * 60,
        options: PostOptions::default(),
        post: true,
    };
    app.posting.add_manual(&entry, &Auckland).unwrap();
    outbox.send_due().await.unwrap();

    // The same entry again; its first send fails before reaching Jira.
    app.clock.advance(1);
    app.posting.add_manual(&entry, &Auckland).unwrap();
    jira.behave(PostBehaviour::Offline);
    outbox.send_due().await.unwrap();
    jira.behave(PostBehaviour::Accept);
    app.clock.advance(1);
    outbox.send_due().await.unwrap();

    assert_eq!(jira.saved_count(), 2);
    let ids: Vec<_> = all_worklogs(&app)
        .into_iter()
        .map(|w| w.jira_worklog_id.unwrap())
        .collect();
    assert_ne!(ids[0], ids[1]);
}

#[tokio::test]
async fn a_refused_post_waits_for_the_user_and_shows_jiras_reason() {
    let app = app();
    let jira = Arc::new(FakeJira::new(PostBehaviour::Refuse));
    queue_one(&app);
    let outbox = outbox(&app, &jira);

    outbox.send_due().await.unwrap();

    let failed = &all_worklogs(&app)[0];
    assert_eq!(failed.state, WorklogState::Failed);
    assert!(
        failed.next_attempt_at.is_none(),
        "retrying can't fix this by itself"
    );
    assert!(
        failed
            .error
            .as_deref()
            .unwrap()
            .contains("enable time tracking")
    );

    // The user fixes it in Jira and presses Retry.
    jira.behave(PostBehaviour::Accept);
    outbox.retry_failed().unwrap();
    assert_eq!(outbox.send_due().await.unwrap(), 1);
}

// ---- board totals ------------------------------------------------------------------------

struct NoIssues;

#[async_trait]
impl IssueApi for NoIssues {
    async fn issue(&self, _: &JiraSession, key: &IssueKey) -> Result<Task, JiraError> {
        Err(JiraError::IssueNotFound {
            key: key.to_string(),
        })
    }
    async fn search(&self, _: &JiraSession, _: &str, _: u32) -> Result<Vec<Task>, JiraError> {
        Ok(Vec::new())
    }
}

#[test]
fn today_counts_posted_unposted_and_running_time_but_not_yesterday() {
    let app = app();
    let tasks = TaskService::new(TaskServiceDeps {
        tasks: app.tasks.clone(),
        segments: app.segments.clone(),
        worklogs: app.worklogs.clone(),
        issues: Arc::new(NoIssues),
        sessions: Arc::new(FakeSessions),
        clock: app.clock.clone(),
    });
    // Yesterday, unposted: 30 min.
    app.segments
        .add_closed(
            &key("WEB-1"),
            local_on(20, 9, 0),
            local_on(20, 9, 30),
            SegmentOrigin::Manual,
        )
        .unwrap();
    // Today, posted: 1 h.
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.advance(60);
    app.posting
        .post_timer(&key("WEB-1"), &PostOptions::default(), &Auckland)
        .ok();
    // Today, running for 15 min.
    app.timers.start(&key("WEB-1")).unwrap();
    app.clock.advance(15);

    let board = tasks.board(&Auckland).unwrap();
    let now = app.clock.now();
    let row = board
        .rows
        .iter()
        .find(|r| r.task.key == key("WEB-1"))
        .unwrap();

    // Posting the timer took yesterday's segment too (one worklog per day), so only the
    // running 15 minutes are unposted, and today is 1 h + 15 min.
    assert_eq!(row.today_seconds(now), 75 * 60);
    assert_eq!(row.unposted_seconds(now), 15 * 60);
    assert_eq!(row.elapsed_seconds(now), 15 * 60);
    assert_eq!(board.outbox.waiting, 2);
}

#[test]
fn a_task_with_unposted_time_cannot_be_hidden() {
    let app = app();
    let tasks = TaskService::new(TaskServiceDeps {
        tasks: app.tasks.clone(),
        segments: app.segments.clone(),
        worklogs: app.worklogs.clone(),
        issues: Arc::new(NoIssues),
        sessions: Arc::new(FakeSessions),
        clock: app.clock.clone(),
    });
    app.timers.start(&key("WEB-1")).unwrap();

    assert!(matches!(
        tasks.hide(&key("WEB-1")),
        Err(TaskError::HasUnpostedTime { .. })
    ));
    assert!(tasks.hide(&key("WEB-2")).is_ok());
}
