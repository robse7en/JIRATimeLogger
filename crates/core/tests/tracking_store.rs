// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use chrono::{DateTime, Duration, TimeZone, Utc};
use jtl_core::issue_key::IssueKey;
use jtl_core::store::{
    SegmentRepo, Snapshot, SqliteSegmentRepo, SqliteTaskRepo, SqliteWorklogRepo, StoreError,
    TaskRepo, WorklogRepo, open_database,
};
use jtl_core::tracking::model::{
    EstimateAdjustment, NewWorklog, SegmentOrigin, StatusCategory, Task, WorklogId, WorklogState,
};
use tempfile::TempDir;

struct Store {
    _dir: TempDir,
    path: std::path::PathBuf,
    tasks: SqliteTaskRepo,
    segments: SqliteSegmentRepo,
    worklogs: SqliteWorklogRepo,
}

fn store() -> Store {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jtl.db");
    let db = open_database(&path).unwrap();
    Store {
        path,
        tasks: SqliteTaskRepo::new(db.clone()),
        segments: SqliteSegmentRepo::new(db.clone()),
        worklogs: SqliteWorklogRepo::new(db.clone()),
        _dir: dir,
    }
}

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 21, hour, minute, 0).unwrap()
}

fn key(text: &str) -> IssueKey {
    IssueKey::parse(text).unwrap()
}

fn task(text: &str) -> Task {
    Task {
        key: key(text),
        summary: format!("Summary of {text}"),
        status: "In Progress".into(),
        status_category: StatusCategory::InProgress,
        project: "WEB".into(),
        issue_type: "Task".into(),
    }
}

fn worklog(issue: &str, seconds: i64) -> NewWorklog {
    NewWorklog {
        id: WorklogId::new_random(),
        issue_key: key(issue),
        started: at(9, 0),
        tz_offset_seconds: 13 * 3600,
        seconds,
        comment: String::new(),
        estimate: EstimateAdjustment::Auto,
    }
}

fn store_with_task(issue: &str) -> Store {
    let store = store();
    store.tasks.upsert(&task(issue), at(8, 0)).unwrap();
    store
}

#[test]
fn an_issue_can_have_only_one_running_timer() {
    let store = store_with_task("WEB-1");
    store.segments.start(&key("WEB-1"), at(9, 0)).unwrap();

    // A second running segment would double-count the time.
    assert!(store.segments.start(&key("WEB-1"), at(9, 5)).is_err());
    assert_eq!(store.segments.running().unwrap().len(), 1);
}

#[test]
fn stopping_never_ends_a_segment_before_it_started() {
    let store = store_with_task("WEB-1");
    store.segments.start(&key("WEB-1"), at(9, 0)).unwrap();

    // The clock went backwards (for example after a time sync).
    let stopped = store
        .segments
        .stop(&key("WEB-1"), at(8, 50))
        .unwrap()
        .unwrap();

    assert_eq!(stopped.end, Some(at(9, 0)));
}

#[test]
fn a_segment_can_be_posted_only_once() {
    let store = store_with_task("WEB-1");
    let segment = store
        .segments
        .add_closed(&key("WEB-1"), at(9, 0), at(10, 0), SegmentOrigin::Manual)
        .unwrap();
    let first = Snapshot {
        worklog: worklog("WEB-1", 3600),
        segment_ids: vec![segment.id],
    };
    store.worklogs.snapshot(&[first], at(10, 0)).unwrap();

    // A double-click, a retry or a second dialog tries to post the same time again.
    let second = Snapshot {
        worklog: worklog("WEB-1", 3600),
        segment_ids: vec![segment.id],
    };
    let result = store.worklogs.snapshot(&[second], at(10, 1));

    assert!(matches!(result, Err(StoreError::AlreadyPosted)));
    // The failed snapshot left no second worklog behind.
    let all = store.worklogs.started_between(at(0, 0), at(23, 0)).unwrap();
    assert_eq!(all.len(), 1);
}

#[test]
fn a_failed_snapshot_changes_nothing() {
    let store = store_with_task("WEB-1");
    let finished = store
        .segments
        .add_closed(&key("WEB-1"), at(9, 0), at(10, 0), SegmentOrigin::Timer)
        .unwrap();
    let running = store.segments.start(&key("WEB-1"), at(10, 0)).unwrap();

    // A running segment can't be posted; the whole snapshot must roll back.
    let snapshot = Snapshot {
        worklog: worklog("WEB-1", 3600),
        segment_ids: vec![finished.id, running.id],
    };
    let result = store.worklogs.snapshot(&[snapshot], at(10, 30));

    assert!(matches!(result, Err(StoreError::AlreadyPosted)));
    let unposted = store.segments.unposted_for(&key("WEB-1")).unwrap();
    assert_eq!(
        unposted.len(),
        2,
        "the finished segment must still be unposted"
    );
    assert!(
        store
            .worklogs
            .started_between(at(0, 0), at(23, 0))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn the_outbox_claims_each_worklog_once_and_counts_attempts() {
    let store = store_with_task("WEB-1");
    let segment = store
        .segments
        .add_closed(&key("WEB-1"), at(9, 0), at(10, 0), SegmentOrigin::Timer)
        .unwrap();
    let content = worklog("WEB-1", 3600);
    let id = content.id.clone();
    store
        .worklogs
        .snapshot(
            &[Snapshot {
                worklog: content,
                segment_ids: vec![segment.id],
            }],
            at(10, 0),
        )
        .unwrap();

    let claimed = store.worklogs.claim_next_due(at(10, 0)).unwrap().unwrap();
    assert_eq!(claimed.state, WorklogState::Sending);
    assert_eq!(claimed.attempts, 1);
    // While it's being sent, nothing else can take it.
    assert!(store.worklogs.claim_next_due(at(10, 0)).unwrap().is_none());

    // The app stopped mid-send. On restart it's queued again with its attempt remembered.
    assert_eq!(store.worklogs.requeue_interrupted().unwrap(), 1);
    let again = store.worklogs.claim_next_due(at(10, 5)).unwrap().unwrap();
    assert_eq!(again.content.id, id);
    assert_eq!(again.attempts, 2);
}

#[test]
fn a_damaged_worklog_is_set_aside_so_the_rest_still_send() {
    let store = store_with_task("WEB-1");
    let mut ids = Vec::new();
    for hour in [9, 10] {
        let segment = store
            .segments
            .add_closed(
                &key("WEB-1"),
                at(hour, 0),
                at(hour, 30),
                SegmentOrigin::Manual,
            )
            .unwrap();
        let content = worklog("WEB-1", 1800);
        ids.push(content.id.clone());
        let snapshot = Snapshot {
            worklog: content,
            segment_ids: vec![segment.id],
        };
        store.worklogs.snapshot(&[snapshot], at(11, hour)).unwrap();
    }
    // Damage the older one, as a bug or a bad disk could.
    rusqlite::Connection::open(&store.path)
        .unwrap()
        .execute(
            "update worklog set started_utc = 'garbage' where id = ?1",
            [ids[0].as_str()],
        )
        .unwrap();

    let claimed = store.worklogs.claim_next_due(at(12, 0)).unwrap().unwrap();

    assert_eq!(
        claimed.content.id, ids[1],
        "the queue moved past the damaged entry"
    );
    let summary = store.worklogs.summary().unwrap();
    assert_eq!(summary.failed, 1);
    assert!(summary.latest_error.unwrap().contains("damaged"));
}

#[test]
fn a_failure_waits_for_its_retry_time() {
    let store = store_with_task("WEB-1");
    let segment = store
        .segments
        .add_closed(&key("WEB-1"), at(9, 0), at(10, 0), SegmentOrigin::Timer)
        .unwrap();
    let content = worklog("WEB-1", 3600);
    let id = content.id.clone();
    store
        .worklogs
        .snapshot(
            &[Snapshot {
                worklog: content,
                segment_ids: vec![segment.id],
            }],
            at(10, 0),
        )
        .unwrap();
    store.worklogs.claim_next_due(at(10, 0)).unwrap();

    store
        .worklogs
        .mark_failed(&id, "offline", Some(at(10, 0) + Duration::minutes(1)))
        .unwrap();

    assert!(store.worklogs.claim_next_due(at(10, 0)).unwrap().is_none());
    assert!(store.worklogs.claim_next_due(at(10, 1)).unwrap().is_some());
}

#[test]
fn a_failure_that_needs_the_user_waits_until_retried() {
    let store = store_with_task("WEB-1");
    let segment = store
        .segments
        .add_closed(&key("WEB-1"), at(9, 0), at(10, 0), SegmentOrigin::Timer)
        .unwrap();
    let content = worklog("WEB-1", 3600);
    let id = content.id.clone();
    store
        .worklogs
        .snapshot(
            &[Snapshot {
                worklog: content,
                segment_ids: vec![segment.id],
            }],
            at(10, 0),
        )
        .unwrap();
    store.worklogs.claim_next_due(at(10, 0)).unwrap();
    store
        .worklogs
        .mark_failed(&id, "Time tracking is off", None)
        .unwrap();

    assert!(store.worklogs.claim_next_due(at(23, 0)).unwrap().is_none());
    let summary = store.worklogs.summary().unwrap();
    assert_eq!(summary.failed, 1);
    assert_eq!(
        summary.latest_error.as_deref(),
        Some("Time tracking is off")
    );

    store.worklogs.retry_failed(at(11, 0)).unwrap();
    assert!(store.worklogs.claim_next_due(at(11, 0)).unwrap().is_some());
}

#[test]
fn hiding_a_task_keeps_it_and_adding_it_again_shows_it() {
    let store = store_with_task("WEB-1");
    store.tasks.set_hidden(&key("WEB-1"), true).unwrap();
    assert!(store.tasks.list_visible().unwrap().is_empty());

    store.tasks.upsert(&task("WEB-1"), at(9, 0)).unwrap();

    assert_eq!(store.tasks.list_visible().unwrap().len(), 1);
}

#[test]
fn recent_tasks_are_the_last_ones_timed() {
    let store = store();
    for issue in ["WEB-1", "WEB-2", "WEB-3"] {
        store.tasks.upsert(&task(issue), at(8, 0)).unwrap();
    }
    store.tasks.touch_used(&key("WEB-2"), at(9, 0)).unwrap();
    store.tasks.touch_used(&key("WEB-1"), at(10, 0)).unwrap();

    let recent: Vec<String> = store
        .tasks
        .recent(5)
        .unwrap()
        .into_iter()
        .map(|t| t.key.to_string())
        .collect();

    assert_eq!(recent, ["WEB-1", "WEB-2"]);
}
