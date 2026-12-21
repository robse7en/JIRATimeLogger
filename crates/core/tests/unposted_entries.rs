//! Unposted time across days: what Today shows, the date a late post gets, and editing entries.
//! A real database with a fake clock; Jira is never called.
// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use chrono_tz::Pacific::Auckland;
use jtl_core::connection::{ConnectionError, SessionProvider, SignedIn};
use jtl_core::issue_key::IssueKey;
use jtl_core::jira::{IssueApi, JiraError, JiraSession};
use jtl_core::store::{
    SegmentRepo, SqliteSegmentRepo, SqliteTaskRepo, SqliteWorklogRepo, TaskRepo, WorklogRepo,
    open_database,
};
use jtl_core::time::{Clock, local_to_utc};
use jtl_core::tracking::entries::{EntryEdit, EntryError, EntryService};
use jtl_core::tracking::model::{StatusCategory, Task, Worklog};
use jtl_core::tracking::posting::{ManualEntry, PostOptions, PostService};
use jtl_core::tracking::tasks::{TaskRow, TaskService, TaskServiceDeps};
use tempfile::TempDir;

struct FakeClock(Mutex<DateTime<Utc>>);

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

/// Never asked: nothing here talks to Jira.
struct NoJira;

#[async_trait]
impl SessionProvider for NoJira {
    async fn signed_in(&self) -> Result<SignedIn, ConnectionError> {
        Err(ConnectionError::NotSetUp)
    }
    fn forget(&self) {}
}

#[async_trait]
impl IssueApi for NoJira {
    async fn issue(&self, _: &JiraSession, key: &IssueKey) -> Result<Task, JiraError> {
        Err(JiraError::IssueNotFound {
            key: key.to_string(),
        })
    }
    async fn search(&self, _: &JiraSession, _: &str, _: u32) -> Result<Vec<Task>, JiraError> {
        Ok(Vec::new())
    }
}

struct App {
    _dir: TempDir,
    clock: Arc<FakeClock>,
    segments: Arc<SqliteSegmentRepo>,
    worklogs: Arc<SqliteWorklogRepo>,
    tasks: TaskService,
    posting: PostService,
    entries: EntryService,
}

/// Local time in Auckland in December 2026 (UTC+13).
fn local_on(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    local_to_utc(date(day), time(hour, minute), &Auckland)
}

fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
}

fn time(hour: u32, minute: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(hour, minute, 0).unwrap()
}

fn key(text: &str) -> IssueKey {
    IssueKey::parse(text).unwrap()
}

fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let db = open_database(&dir.path().join("jtl.db")).unwrap();
    let clock = Arc::new(FakeClock(Mutex::new(local_on(21, 17, 0))));
    let task_repo = Arc::new(SqliteTaskRepo::new(db.clone()));
    let segments = Arc::new(SqliteSegmentRepo::new(db.clone()));
    let worklogs = Arc::new(SqliteWorklogRepo::new(db));
    for issue in ["WEB-1", "WEB-2"] {
        let task = Task {
            key: key(issue),
            summary: issue.into(),
            status: "In Progress".into(),
            status_category: StatusCategory::InProgress,
            project: "WEB".into(),
            issue_type: "Task".into(),
        };
        task_repo.upsert(&task, local_on(1, 9, 0)).unwrap();
    }
    App {
        tasks: TaskService::new(TaskServiceDeps {
            tasks: task_repo,
            segments: segments.clone(),
            worklogs: worklogs.clone(),
            issues: Arc::new(NoJira),
            sessions: Arc::new(NoJira),
            clock: clock.clone(),
        }),
        posting: PostService::new(segments.clone(), worklogs.clone(), clock.clone()),
        entries: EntryService::new(segments.clone()),
        clock,
        segments,
        worklogs,
        _dir: dir,
    }
}

impl App {
    /// Saves a manual entry as unposted time, the way "Save as draft" does.
    fn draft(&self, issue: &str, day: u32, hour: u32, minutes: i64) {
        let entry = ManualEntry {
            key: key(issue),
            date: date(day),
            start: time(hour, 0),
            seconds: minutes * 60,
            options: PostOptions::default(),
            post: false,
        };
        self.posting.add_manual(&entry, &Auckland).unwrap();
    }

    fn set_day(&self, day: u32, hour: u32) {
        *self.clock.0.lock().unwrap() = local_on(day, hour, 0);
    }

    /// The row's Send button: post everything unposted, no comment.
    fn send(&self, issue: &str) {
        self.posting
            .post_timer(&key(issue), &PostOptions::default(), &Auckland)
            .unwrap();
    }

    fn row(&self, issue: &str) -> TaskRow {
        let board = self.tasks.board(&Auckland).unwrap();
        board
            .rows
            .into_iter()
            .find(|row| row.task.key == key(issue))
            .unwrap()
    }

    fn worklogs(&self) -> Vec<Worklog> {
        self.worklogs
            .started_between(local_on(1, 0, 0), local_on(31, 0, 0))
            .unwrap()
    }

    fn unposted_ids(&self, issue: &str) -> Vec<i64> {
        let segments = self.segments.unposted_for(&key(issue)).unwrap();
        segments.into_iter().map(|s| s.id).collect()
    }
}

// ---- across days --------------------------------------------------------------------------

#[test]
fn the_next_day_unposted_time_still_shows_but_today_starts_at_zero() {
    let app = app();
    app.draft("WEB-1", 21, 10, 90);

    app.set_day(22, 9);
    let row = app.row("WEB-1");

    // Yesterday's time isn't today's work, but it must not vanish from Unposted either.
    let now = app.clock.now();
    assert_eq!(row.today_seconds(now), 0);
    assert_eq!(row.unposted_seconds(now), 90 * 60);
    assert!(row.has_entries());
}

#[test]
fn sending_days_later_posts_on_the_day_the_time_was_entered_for() {
    let app = app();
    // Entered on Monday the 21st for that morning, and for the Friday before.
    app.draft("WEB-1", 21, 10, 90);
    app.draft("WEB-1", 18, 14, 30);

    // Sent on Thursday the 24th.
    app.set_day(24, 11);
    app.send("WEB-1");

    let mut posted: Vec<(DateTime<Utc>, i64)> = app
        .worklogs()
        .iter()
        .map(|w| (w.content.started, w.content.seconds))
        .collect();
    posted.sort();
    // One worklog per day worked, each on its own day, never on the day it was sent.
    assert_eq!(
        posted,
        vec![
            (local_on(18, 14, 0), 30 * 60),
            (local_on(21, 10, 0), 90 * 60)
        ]
    );
    assert!(app.unposted_ids("WEB-1").is_empty());
}

// ---- editing ------------------------------------------------------------------------------

#[test]
fn an_edited_entry_moves_to_its_new_day_and_posts_there() {
    let app = app();
    app.draft("WEB-1", 21, 10, 90);
    let entry = app.entries.entries(&key("WEB-1"), &Auckland).unwrap()[0].clone();
    assert_eq!(
        (entry.date, entry.start, entry.seconds),
        (date(21), time(10, 0), 90 * 60)
    );

    app.entries
        .apply(
            &[EntryEdit::Change {
                id: entry.id,
                date: date(20),
                start: time(13, 15),
                seconds: 45 * 60,
            }],
            &Auckland,
        )
        .unwrap();
    app.send("WEB-1");

    let posted = app.worklogs();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].content.started, local_on(20, 13, 15));
    assert_eq!(posted[0].content.seconds, 45 * 60);
}

#[test]
fn deleting_an_entry_removes_only_that_time() {
    let app = app();
    app.draft("WEB-1", 21, 9, 30);
    app.draft("WEB-1", 21, 13, 60);
    let first = app.unposted_ids("WEB-1")[0];

    app.entries
        .apply(&[EntryEdit::Delete { id: first }], &Auckland)
        .unwrap();

    let now = app.clock.now();
    assert_eq!(app.row("WEB-1").unposted_seconds(now), 60 * 60);
}

#[test]
fn edits_apply_all_or_nothing_if_time_was_posted_meanwhile() {
    let app = app();
    app.draft("WEB-1", 21, 9, 30);
    app.draft("WEB-2", 21, 10, 30);
    let one = app.unposted_ids("WEB-1")[0];
    let two = app.unposted_ids("WEB-2")[0];
    // The second entry is posted while the edit is open.
    app.send("WEB-2");

    let result = app.entries.apply(
        &[
            EntryEdit::Change {
                id: one,
                date: date(21),
                start: time(9, 0),
                seconds: 5 * 60,
            },
            EntryEdit::Delete { id: two },
        ],
        &Auckland,
    );

    // Posted time can't be changed or deleted locally, and the other edit is rolled back.
    assert!(matches!(result, Err(EntryError::Changed)));
    let entry = &app.entries.entries(&key("WEB-1"), &Auckland).unwrap()[0];
    assert_eq!(entry.seconds, 30 * 60);
    assert_eq!(app.worklogs().len(), 1);
}

#[test]
fn an_entry_cannot_be_shortened_below_a_minute() {
    let app = app();
    app.draft("WEB-1", 21, 9, 30);
    let id = app.unposted_ids("WEB-1")[0];

    let result = app.entries.apply(
        &[EntryEdit::Change {
            id,
            date: date(21),
            start: time(9, 0),
            seconds: 0,
        }],
        &Auckland,
    );

    assert!(matches!(result, Err(EntryError::TooShort)));
    assert_eq!(
        app.entries.entries(&key("WEB-1"), &Auckland).unwrap()[0].seconds,
        30 * 60
    );
}

#[test]
fn a_running_timer_is_not_offered_for_editing() {
    let app = app();
    let running = app
        .segments
        .start(&key("WEB-1"), local_on(21, 16, 0))
        .unwrap();

    // It's still counting, so editing it would race the clock.
    assert!(
        app.entries
            .entries(&key("WEB-1"), &Auckland)
            .unwrap()
            .is_empty()
    );
    let result = app
        .entries
        .apply(&[EntryEdit::Delete { id: running.id }], &Auckland);
    assert!(matches!(result, Err(EntryError::Changed)));
    assert_eq!(app.unposted_ids("WEB-1"), vec![running.id]);
}

#[test]
fn a_zero_length_entry_can_still_be_edited_so_it_can_be_deleted() {
    let app = app();
    // A double-clicked play button: started and stopped in the same second.
    app.segments
        .add_closed(
            &key("WEB-1"),
            local_on(21, 9, 0),
            local_on(21, 9, 0),
            jtl_core::tracking::model::SegmentOrigin::Timer,
        )
        .unwrap();

    // Without Edit it could never be cleared, and the issue could never be removed.
    assert!(app.row("WEB-1").has_entries());
    assert_eq!(
        app.entries.entries(&key("WEB-1"), &Auckland).unwrap().len(),
        1
    );
}
