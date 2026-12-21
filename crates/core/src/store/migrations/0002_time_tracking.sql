-- Issues on the task list, cached from Jira.
create table task (
    issue_key text primary key not null,
    summary text not null,
    status text not null,
    -- Jira's status category key: 'new', 'indeterminate' or 'done'.
    status_category text not null,
    project text not null,
    issue_type text not null,
    source text not null check (source in ('manual', 'jql')),
    pinned integer not null default 0 check (pinned in (0, 1)),
    hidden integer not null default 0 check (hidden in (0, 1)),
    last_seen_in_jql_at text,
    last_used_at text,
    created_at text not null
) strict;

-- One post to Jira. Created as a snapshot of segments before anything is sent, so a retry
-- resends this record and never builds a second one.
create table worklog (
    -- A UUID made locally.
    id text primary key not null,
    issue_key text not null references task (issue_key),
    started_utc text not null,
    -- The local UTC offset when the time was worked, for Jira's `started` field.
    tz_offset_seconds integer not null,
    seconds integer not null check (seconds >= 60),
    comment text not null default '',
    adjust_estimate text not null check (adjust_estimate in ('auto', 'leave', 'new', 'manual')),
    -- The value for 'new' (set to) or 'manual' (reduce by).
    estimate_seconds integer,
    state text not null check (state in ('pending', 'sending', 'posted', 'failed')),
    jira_worklog_id text,
    error text,
    -- How many times sending was started. More than zero means an earlier attempt may have
    -- reached Jira, so Jira is checked before sending again.
    attempts integer not null default 0,
    -- When the outbox may try again. Null on a failure that needs the user (or on success).
    next_attempt_at text,
    created_at text not null,
    posted_at text
) strict;

-- A stretch of tracked time. Unposted while worklog_id is null.
create table segment (
    id integer primary key,
    issue_key text not null references task (issue_key),
    start_utc text not null,
    -- Null while the timer is running.
    end_utc text,
    origin text not null check (origin in ('timer', 'manual')),
    worklog_id text references worklog (id),
    check (end_utc is null or end_utc >= start_utc)
) strict;

-- At most one running timer per issue.
create unique index segment_one_running_per_issue on segment (issue_key) where end_utc is null;
create index segment_by_worklog on segment (worklog_id);
create index segment_by_start on segment (start_utc);
create index worklog_by_state on worklog (state);
