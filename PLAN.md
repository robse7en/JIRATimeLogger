# JIRA Time Logger: Plan (v0.3, 2026-12-21)

An open-source desktop app for logging time to Jira Cloud with a better UI/UX than Jira StopWatch. Written in pure
Rust, it runs from the tray, auto-adds your In Progress issues, and lets you post timer or manual time on any date.

> **Status: architecture decided.** A few smaller open questions remain in section 10; everything else
> is a **default (assumption)** that can be changed.
>
> **Decisions so far:**
> 1. Pure Rust, no web UI.
> 2. Jira Cloud, signed in with an API token.
> 3. Single or multiple running timers, switchable in settings.
> 4. Released as open source, under the MIT licence.
> 5. Name: "JIRA Time Logger" (crates `jtl-core`, `jtl-platform`, `jira-time-logger`).
>
> **About the reference:** section 1 is based on the README of https://github.com/jirastopwatch/jirastopwatch
> and its documentation page (https://jirastopwatch.github.io/documentation). I haven't read the source code.

---

## 1. Baseline: what Jira StopWatch does (from its README and documentation)

- **Platform:** a Windows desktop app in .NET, installed from an MSI. It also runs on Linux under Mono. It talks to
  Jira through RestSharp.
- **Sign-in:** a Jira base URL plus username and password. The docs mention connection problems on Cloud after the
  move to Atlassian ID/SSO.
- **Choosing issues:**
  - A filter dropdown shows "My open issues" plus your saved and favourite Jira filters.
  - Each timer row has an issue dropdown fed by that filter.
  - You can also type an issue key, or **paste a Jira URL**, and the key is pulled out of it.
- **Timer rows:** add, delete and reorder rows. Pressing play on one timer **pauses the one that was running**, so only
  one runs at a time. Time is shown in Jira format (`2h 34m`). You can edit a row's time by hand.
- **Submit worklog:** a dialog with a comment and a remaining-estimate adjustment, the same choices Jira offers. The
  timer resets after submitting. Time is always logged as "now"; there's **no date picker**.
- **Keyboard shortcuts:**

  | Keys | Action |
  |---|---|
  | Ctrl+P | Play/pause |
  | Ctrl+L | Submit worklog |
  | Ctrl+E | Edit time |
  | Ctrl+R | Reset |
  | Ctrl+N | New row |
  | Ctrl+Del | Delete row |
  | Ctrl+Up / Ctrl+Down | Move row up/down |
  | Ctrl+O | Open the issue in a browser |
  | Ctrl+C | Copy the issue key |
  | Ctrl+V | Paste, extracting the key from a URL |
  | Ctrl+I | Focus the issue box |
  | Alt+Down | Open the issue dropdown |

- **Advanced settings:**
  - **Saving timers on exit**, three modes:
    - reset everything (the default)
    - keep the times and pause the running timer
    - keep the times and **keep the running timer counting** while the app is closed
  - **Pause the timer when the screen is locked.**
  - **Where the comment goes:** the worklog comment, a normal issue comment, or both.
  - **Change the issue status when you press play:** a list of transition names, such as "In progress" or
    "Start progress". On play, the app sends the first one that's available on the issue.

**Where it falls short (what we fix):**
- No date picker for back-dated time.
- Password sign-in instead of an API token, and that sign-in is fragile on Cloud.
- It doesn't auto-sync your In Progress work. Issues come from a filter you pick from by hand.
- No daily or weekly view, no idle detection (only pause-on-lock), and no reminders.
- A failed post isn't queued for retry. There's no history of what you've posted, and no way to edit or delete posts.
- Timers live in memory and are only saved on a clean exit, so a crash or power loss can lose time.
- The docs don't mention a tray mode. You asked for one, so it's in the plan either way.

**Worth keeping from it (now in the plan):**
- Pasting a URL to add an issue.
- The keyboard shortcuts above, kept the same where it makes sense (section 5.7).
- The three save-on-exit modes. In our design these become the crash-recovery prompt.
- Pause on screen lock.
- The option for where the comment goes.
- A configurable list of transition names for "change status on play".

---

## 2. Goals and non-goals

**MVP goals**
1. Add a Jira issue by key or search, then run a timer **or** enter time by hand (`1h 30m`), on a **chosen date**.
2. Post the time to Jira as a worklog, with a comment and remaining-estimate handling.
3. Auto-add issues that match a **configurable JQL**. The default selects your In Progress issues.
4. Minimise or close to the **system tray**, with tray controls.
5. A noticeably better UX: fast keyboard flow, clear daily totals, no lost time.

**Non-goals (for now)**
- Tempo Timesheets API (native Jira worklogs only)
- Jira Server/Data Center and OAuth
- Multiple Jira sites
- Mobile
- Team-wide reporting

---

## 3. Stack (pure Rust)

| Layer | Choice | Why |
|---|---|---|
| UI | **Slint ≥ 1.17** (`.slint` markup, Fluent style on Windows) | The most polished-looking pure-Rust toolkit, with declarative markup and a live preview. Since 1.17 (June 2026) it has a built-in `SystemTrayIcon` (Windows notification area, macOS menu bar, Linux StatusNotifierItem). It runs on Windows, macOS and Linux. |
| Async + HTTP | `tokio` on a background thread, `reqwest` (rustls), `serde` | Slint's event loop owns the main thread. Background work reports back through `slint::invoke_from_event_loop`. |
| Time | `chrono` + `chrono-tz` | Local offsets for worklog `started`, midnight splits, daylight saving. |
| Storage | **SQLite** via `rusqlite` (bundled) + `rusqlite_migration` | Saves on every change, so a crash loses nothing. Easy to query for daily and weekly views. |
| Secrets | `keyring` | Windows Credential Manager, macOS Keychain, Linux Secret Service. The token never goes in a config file. |
| OS integration | `global-hotkey` (hotkeys), `auto-launch` (start with the OS), `notify-rust` (notifications), `interprocess` (single instance + "show window"), `windows` crate (idle via `GetLastInputInfo`, lock/unlock events) | All work without Tauri. Idle/lock is Windows-first; macOS/Linux versions follow later. |
| Tests | `cargo test`, `wiremock` for the Jira client, Slint's testing backend for UI smoke tests | |

**Alternatives considered:**
- **egui/eframe** (MIT/Apache): quickest to build, but it looks like a developer tool. Hiding to the tray needs workarounds.
- **iced** (MIT): a good Elm-style architecture, but it has no built-in tray, so the `tray-icon` crate has to be wired
  into its event loop by hand.

**Licensing note (decided: MIT):**
- Slint itself is licensed under GPLv3, a free royalty-free licence, or a commercial licence.
- Under the **royalty-free licence**, our own code can be **MIT**. The condition is showing Slint
  attribution, such as the `AboutSlint` widget in the About screen.
- The alternative is releasing the whole app under GPLv3.
- I'll confirm this against the licence text before the first release.

---

## 4. Architecture

Cargo workspace with three crates, so the core logic has no UI or OS dependencies and is fully unit-testable:

```
Cargo.toml                 workspace
crates/
  core/                    no UI or OS deps
    domain/
      duration.rs          parse/format "1h 30m", "1.5h", "90m"; rounding rules
      timer.rs             TimerService: start/stop/switch, single or multiple mode, segments, idle trim (takes a Clock trait)
      worklog.rs           builds the worklog payload: started (with offset), seconds, ADF comment
    jira/
      client.rs            JiraApi trait + ReqwestJiraClient (auth, retry/backoff, 429 handling)
      auth.rs              classic token (site URL) vs scoped token (api.atlassian.com gateway + cloudId)
      models.rs            Issue, Worklog, Transition DTOs
    sync/
      issue_sync.rs        polls the configured JQL and merges results into the task list
      outbox.rs            posts pending worklogs, retries, prevents duplicates
    store/
      db.rs, migrations/, repositories (TaskRepo, SegmentRepo, WorklogRepo, SettingsRepo)
  platform/                OS integration behind traits: idle, lock/unlock, sleep/resume, autostart,
                           single instance, notifications, global hotkeys, secrets
  app/                     binary: Slint UI, tray, wiring
    ui/                    .slint files (main window, dialogs, settings, tray menu)
    src/main.rs            builds services, starts the tokio thread, runs the Slint event loop
    src/bridge.rs          thin glue: UI callbacks → services, service events → Slint models (no logic here)
```

Services sit behind traits (`JiraApi`, `Clock`, repos, platform traits) and are injected at startup. That lets unit tests mock Jira
and time.

### Data model (SQLite)

- `task`: `issue_key` (PK), summary, status, status_category, project, issue_type, `source` (`manual` | `jql`),
  `pinned`, `hidden`, `last_seen_in_jql_at`, `created_at`
- `segment`: a stretch of tracked time. id, `issue_key`, `start_utc`, `end_utc` (null while running), `origin`
  (`timer` | `manual`), `worklog_id` (null until posted)
- `worklog`: local record of a post. id (UUID), `issue_key`, `started_local` + `tz_offset`, `seconds`, comment,
  `adjust_estimate`, `state` (`draft` | `pending` | `posted` | `failed`), `jira_worklog_id`, `error`, `attempts`
- `setting`: key/value. The site URL, email and auth mode are stored here; the token lives in the OS credential store.

**Key design decisions**
- **Timers store timestamps, not ticks.** Elapsed time = `now - start_utc`. This is right across sleep, crashes and clock
  drift. A heartbeat every 30 s writes `last_alive_utc`. After a crash, the app asks: "Timer was running on DG-123
  until 14:05. Keep until now / stop at 14:05 / discard".
- **A post is a snapshot.** Posting turns the selected unposted segments into one `worklog` row. That row is marked
  `pending` and the segments are linked to it, all in a single transaction. The outbox then sends it. So a double-click,
  a retry or a crash can't post the same time twice. The UUID is also written into the worklog `properties` so we can
  match it on Jira.
- **Midnight split:** a timer that runs past midnight becomes one worklog per local day, so each day's totals are correct.

---

## 5. Features in detail

### 5.1 Task list (main window)
- **Add an issue:** paste a key (`DG-123`) **or a Jira URL** (the key is pulled out), or search with Ctrl+K. Search runs `summary ~ "text" OR key = X` through
  JQL. The summary, status and type are fetched and shown.
- Each row shows: key (click to open in browser), summary, status chip, today's total, unposted total, and a play/pause button.
- **Saved filters:** a dropdown of your Jira favourite filters, for adding issues from them (as Jira StopWatch does).
- **Pin** issues so auto-sync never removes them. **Hide** issues you don't want to see.
- Groups: *Running*, *In Progress (synced)*, *Pinned/Manual*. Collapsible, with keyboard navigation.

### 5.2 Timer
- **Timer mode is a setting:**
  - **Single** (default): starting a timer pauses the running one.
  - **Multiple:** timers run independently.
  - Switching from multiple to single while several are running asks which one to keep running.
  - The tray tooltip shows the running timer, or "3 timers running".
- **Idle detection** (default 10 min, configurable): when you come back, the app asks "You were idle 25 min: keep /
  discard / move to another issue". In multiple mode, the choice applies to every running timer.
- **Screen lock / sleep:** the default is to pause, then use the same prompt on return.
- **Edit time on the main list:** click a row's unposted time (or double-click it, or press Ctrl+E) to edit it in place.
  - Pick the hours (0–12) and minutes (00–59) from two dropdowns (Slint `ComboBox`). Typing a digit jumps to that
    value, and the arrow keys step through them. Enter saves, Esc cancels.
  - There's no free-text field, so an invalid time can't be entered.
  - The day's totals and progress bar update straight away.
  - Under the hood, the change becomes an adjustment segment, so the history stays intact.
  - Individual segments can still be edited from the row's "More" menu.

### 5.3 Manual entry
- Fields:
  - **Time spent:** hour and minute pickers, with +15m / +30m / +1h and "Round to 15m" buttons.
  - **Date picker:** defaults to today.
  - **Start time:** hour and minute pickers in 24-hour time; defaults to 09:00, or "now minus time spent" with one click.
  - **Comment.**
- The time is still sent to Jira in its own format (for example `1h 30m`, as `timeSpentSeconds`).
- The entry is saved as a `manual` segment. You can post it straight away or keep it as a draft.

### 5.4 Posting to Jira
- **Post one:** a dialog with the date, duration (editable), comment, and remaining-estimate mode (auto / leave / new /
  reduce by). The last-used mode is remembered per user.
- **Review & post all** (end of day): a table of every unposted entry, which you can edit, then post in one go.
- Rules:
  - Minimum 1 minute.
  - Optional rounding (off / 1 / 5 / 15 min, and up or nearest).
  - Comment optional. A setting can make it required.
  - Where the comment goes: the worklog comment (default), a normal issue comment, or both.
- **Outbox:** failures stay `failed` with the error shown, and retry with backoff. Offline work is posted later.
- **Posted history:** a list of past posts, with edit/delete on Jira (`PUT`/`DELETE` worklog).
  - **Delete** applies straight away in the list, with **Undo** for 8 seconds. Only then is the `DELETE` sent to Jira.
  - This avoids "Are you sure?" prompts, which people click through out of habit.
  - The same Undo pattern applies to "Discard idle time".

### 5.5 Auto-sync of In Progress issues
- **Configurable JQL.** Default: `assignee = currentUser() AND statusCategory = "In Progress" ORDER BY updated DESC`.
  It uses `statusCategory` rather than a status name because status names differ between workflows.
- Poll interval: default 5 min, minimum 1 min. There's also a manual refresh, and the app refreshes when the window
  regains focus.
- When an issue **leaves** the JQL:
  - If it has unposted time or a running timer → keep it and mark it "no longer in progress".
  - Otherwise → remove it from the list (configurable: remove / keep / keep for N days).
- Option: **when you start a timer on a To Do issue, move it to In Progress** (off by default; uses the transitions API).
  As in Jira StopWatch, it's driven by a configurable list of transition names (for example "In Progress", "Start
  progress"). The first one available on the issue is sent.

### 5.6 Tray
- **Closing the window hides it to the tray.** Quit is available from the tray menu. Minimise behaves normally (configurable).
- Tray tooltip: `DG-123 · 1:24:10` when running, or `No timer running`. The icon changes when a timer is running.
- Tray menu:
  - Show/Hide
  - Current task with Pause/Resume
  - The 5 most recent tasks for one-click switching
  - "Add time…"
  - "Review & post…"
  - Quit
- Single instance: opening the app a second time focuses the existing window.
- Start with the OS and start minimised (both optional).
- Built on Slint's `SystemTrayIcon`. On Linux it needs a desktop with StatusNotifierItem support (GNOME needs the
  AppIndicator extension).

### 5.7 Settings
- **Jira connection:** site URL (`https://yourname.atlassian.net`), email, API token, and a "Test connection"
  button (calls `/myself`).
  - **Classic tokens** call the site URL directly.
  - **Scoped tokens** must go through `https://api.atlassian.com/ex/jira/{cloudId}`. Sent to the site URL they get a 401.
    The app finds the `cloudId` automatically.
  - A link opens Atlassian's token page. The settings screen also lists the scopes a scoped token needs (to confirm:
    `read:jira-work`, `write:jira-work`, `read:jira-user`).
  - **Token expiry:** new tokens last 1–365 days. On a 401, the app asks you to re-enter the token instead of
    failing silently. You can optionally enter the expiry date to get a reminder a week before.
- Sync JQL, interval, and removal policy
- Timer behaviour: single/multiple mode, idle threshold, pause on lock
- Posting defaults: rounding, estimate mode, comment required, where the comment goes
- Daily target hours
- Theme (follow Windows / light / dark)
- Global hotkeys (system-wide), plus in-window shortcuts kept the same as Jira StopWatch where possible:
  Ctrl+P play/pause, Ctrl+L post, Ctrl+E edit time, Ctrl+N add issue, Ctrl+O open in browser,
  Ctrl+C copy key, Ctrl+V paste key/URL

### 5.8 UX and accessibility rules (from the UI/UX review of the mock)
- **Keyboard first:**
  - Every control is reachable with Tab and has a visible 2px focus ring.
  - Shortcuts are shown next to their actions (Ctrl+K, Ctrl+E, Ctrl+Enter to post, Ctrl+Alt+L).
  - Dialogs take focus when they open, close on Esc, and return focus to whatever opened them.
- **Labels:** every input has a visible label; placeholder text is never the only label. Icon-only buttons have accessible names.
- **Validation:**
  - Times are chosen with hour and minute pickers, so they can't be invalid.
  - Any remaining free-text field (the JQL, the site URL) is checked when it's saved, with the error shown next to
    the field. An invalid value is never silently ignored.
- **Never colour alone:**
  - Running state is green plus a "● Running · 0:42:18" label.
  - Failed posts are red plus the reason.
  - The progress bar's segments also differ in lightness and have a legend.
- **Sizes:**
  - Clickable targets are at least 24×24 px (WCAG 2.2 AA); main actions are 32–36 px.
  - Text is at least 12 px; contrast is at least 4.5:1.
- **Feedback:**
  - Hover and press states use a short (150 ms) transition, turned off when the OS "reduce motion" setting is on.
  - Posting shows a pending state and then success or failure.
  - Status labels don't wrap; a cut-off note shows its full text on hover and focus.
- **Theme:**
  - Light and dark both follow Windows by default.
  - Colours come from one set of named tokens (Slint `global` properties), never hard-coded per screen.
  - Only the light theme is mocked so far.

---

## 6. More suggestions (beyond what you asked for)

**High value / low cost**
1. **Daily and weekly view:** a progress bar toward a daily target (for example 7.5 h), split into posted and unposted. A week grid shows the gaps.
2. **Reminders:**
   - "No timer running for 15 min during work hours"
   - "Timer has run for 3 h on DG-123. Still on it?"
   - "You have 2h 10m unposted. Review & post?" at the end of the day
3. **Global hotkeys:** toggle the timer (e.g. Ctrl+Alt+T), open quick-add (Ctrl+Alt+L), open the command palette.
4. **Command palette (Ctrl+K):** search issues, switch timers, add time, all from the keyboard.
5. **Comment helpers:** recent comments, templates (for example "Code review", "Standup"), and a "use the issue summary" option.
6. **Mini mode:** a small always-on-top widget showing the current task and elapsed time.

**Medium**

7. **Git branch awareness:** watch selected repos. When the checked-out branch contains an issue key (for example
   `feature/DG-12345-…`), offer to switch the timer to that issue. This fits dev workflows well.
8. **Non-ticket time:** set "meeting", "admin" and "support" shortcuts that point at standing Jira tickets.
9. **Edit before posting:** split one block of time across several issues, or merge entries.
10. **Export to CSV** for the day, week, or a date range.

**Later**

11. Outlook calendar import: suggest worklogs from meetings.
12. An in-app "new version available" check against GitHub Releases. Full self-update can follow once releases are signed.
13. Tempo support, if contributors want it.

---

## 7. Phases

| Phase | Scope | Done when |
|---|---|---|
| **0. Scaffold** | Cargo workspace (`core` / `platform` / `app`), Slint window, SQLite migrations, settings screen, OS credential store, Test connection (classic and scoped tokens). Repo basics: LICENSE files, README, CONTRIBUTING, `cargo fmt`/`clippy` config | Connects to your Jira site and shows your name |
| **1. MVP** | Add issue, timer engine (single and multiple modes) with saved segments, manual entry with date, post worklog (comment + estimate mode), outbox with retry, close-to-tray with menu/tooltip, single instance | You can log a full day with only this app; restarts and crashes lose no time; duplicate posts can't happen |
| **2. Sync + views** | JQL auto-sync with removal policy, daily view with target, posted history with edit/delete, review & post all | In Progress issues appear without manual adding; the day's total matches Jira |
| **3. UX polish** | Idle/lock handling, global hotkeys, command palette, reminders, autostart, theme, mini mode | Day-to-day logging needs no mouse; idle time never inflates logs by accident |
| **4. Release** | Auto-transition, git branch awareness, CSV export; Windows installer, first public release (section 8) | A stranger can install it from GitHub Releases and log time in under 5 minutes |

**Testing focus** (Rust unit tests, written as behaviour that must hold):
- duration parsing and rounding
- midnight split
- idle trim
- `started` formatting with the local offset, including around daylight-saving changes
- a post never sends the same segment twice
- sync never removes an issue that has unposted time
- switching single ↔ multiple mode never loses a running timer's time
- Jira client against `wiremock`: 401, 403, 429 and timeouts; classic vs scoped token URL routing

---

## 8. Open source and distribution

- **Licence:** MIT, decided 2026-12-21. Slint is used under its royalty-free licence, so the About screen shows
  `AboutSlint`.
- **Name:** "JIRA Time Logger", the user's decision on 2026-12-21.
  - Risk: "Jira" is an Atlassian trademark, and leading with it can draw a rename request once the project is public.
  - The README should say the project isn't affiliated with or endorsed by Atlassian.
  - Check Atlassian's trademark guidelines before the first public release.
- **Repo:**
  - README with screenshots and a GIF
  - CONTRIBUTING, CODE_OF_CONDUCT, SECURITY.md, CHANGELOG (Keep a Changelog)
  - Issue and PR templates
  - Conventional commits
- **CI (GitHub Actions):**
  - `fmt`, `clippy -D warnings` and `test` on Windows, macOS and Linux
  - Tagged releases build the binaries
  - `cargo-dist` can generate the release workflow and the installers: MSI for Windows, plus shell and PowerShell
    installers.
  - *Note:* my settings block me from writing files under `.github/workflows/`. I'll draft the workflows in `docs/ci/`
    and you copy them in.
- **Platforms:**
  - Windows is first-class.
  - macOS and Linux build in CI from day one, but OS-specific features (idle, lock, autostart) start Windows-only and
    fall back gracefully elsewhere (question 13).
- **Code signing:** unsigned Windows binaries trigger SmartScreen warnings. Options:
  - SignPath Foundation's free signing for open-source projects (to confirm eligibility)
  - Ship unsigned at first and document the warning
- **Packaging:** GitHub Releases first, then winget and Scoop manifests.
- **Privacy and security:**
  - No telemetry.
  - The token is only ever in the OS credential store; it's never logged or written to disk.
  - Logs redact the auth header.
  - Every request goes to the user's own Jira site.
  - `cargo audit` / `cargo deny` run in CI for dependency licences and advisories.

---

## 9. Jira API surface (Cloud v3; check every item against the official docs before building)

| Need | Endpoint | Notes |
|---|---|---|
| Auth check | `GET /rest/api/3/myself` | Basic auth: `email:api_token`. Classic token → site URL; scoped token → `https://api.atlassian.com/ex/jira/{cloudId}/rest/api/3/...` |
| Cloud ID (scoped tokens) | `GET https://{site}.atlassian.net/_edge/tenant_info` | Returns `cloudId` (to confirm) |
| Issue details | `GET /rest/api/3/issue/{key}?fields=summary,status,issuetype,project,timetracking` | |
| Search / sync | `GET or POST /rest/api/3/search/jql` | The old `/rest/api/3/search` **has been removed**. The new one pages with `nextPageToken`, not `startAt`. |
| Add worklog | `POST /rest/api/3/issue/{key}/worklog` | Body: `started` (`2026-12-21T09:00:00.000+1300`), `timeSpentSeconds`, `comment` as an **ADF document**. Send `timeSpentSeconds` **or** `timeSpent`, never both. Estimate settings are **query params**: `adjustEstimate`, `newEstimate`, `reduceBy`. |
| Edit/delete worklog | `PUT` / `DELETE /rest/api/3/issue/{key}/worklog/{id}` | Same estimate query params |
| Transitions | `GET` / `POST /rest/api/3/issue/{key}/transitions` | Only needed for auto-transition |

Also to check:
- Time tracking must be enabled on the project.
- You need the *Work on issues* permission.
- The rate limits that apply to API-token users.
- Whether an org's admin policy allows API tokens, and how short it sets the maximum token lifetime.

---

## 10. Open questions

**Decided (2026-12-21):**
1. UI: **pure Rust** → Slint (section 3).
2. Jira: **Cloud + API token**, native worklogs. Classic and scoped tokens are both supported.
3. Timers: **single or multiple, switchable**. Single is the default.
4. Audience: **open source** (section 8).
5. Licence: **MIT**, with Slint under its royalty-free licence.
6. Name: **JIRA Time Logger** (see the trademark note in section 8).

**Still open:**

13. **Platforms for v1:** Windows only, with macOS/Linux "builds but best effort"? Or full macOS and Linux support
    (idle/lock/autostart) in v1?
14. **Repo home:** your personal GitHub account, or an organisation? This also decides where I'd later create the repo.

**Assumed unless you say otherwise:**

15. The auto-sync JQL default is as in section 5.5, and an issue that leaves the JQL is kept only while it has unposted time.
16. Posting is per task **and** through an end-of-day "review & post all". Comments are optional, the estimate mode defaults to *auto*, and there's no rounding.
17. The worklog `started` time is the first segment's actual start time, in your local zone. Manual entries default to 09:00 on the chosen date.
18. Closing the window hides it to the tray; Quit is in the tray menu.
19. The daily target is 7.5 h (configurable), and the reminders are on.
20. Auto-transitioning an issue to In Progress when you start a timer is off by default.
