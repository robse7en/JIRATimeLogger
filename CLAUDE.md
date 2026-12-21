# JIRA Time Logger

An open-source Windows-first desktop app, written in pure Rust with a Slint UI, for logging time to Jira Cloud.
It auto-adds your In Progress issues, runs timers, takes manual entries on any date, posts worklogs, and lives in
the system tray.

**`PLAN.md` is the source of truth** for scope, architecture, data model, Jira endpoints, UX rules (section 5.8) and
phases (section 7). Read it before starting work. If code and plan disagree, raise it; don't silently follow either.

UI mock (private design canvas, all five screens): https://claude.ai/artifact/TjwLDQzppAo3xxec4HgVGy

## Decisions (don't revisit without the user)

| Topic | Decision |
|---|---|
| UI | Slint ≥ 1.17, Fluent style. Tray via Slint's `SystemTrayIcon`. No web UI, Tauri or JS. |
| Jira | Cloud only, email + API token (classic tokens → site URL; scoped tokens → `https://api.atlassian.com/ex/jira/{cloudId}`). Native worklogs only, no Tempo. |
| Timers | Single or multiple running timers, switchable in settings. Single is the default. |
| Licence | MIT for our code. Slint is used under its royalty-free licence, so the About screen shows Slint's `AboutSlint` widget. |
| Name | Display name "JIRA Time Logger". Crates: `jtl-core`, `jtl-platform`, `jira-time-logger` (the binary). |
| Platform | Windows first. Keep code cross-platform; OS-specific features sit behind `jtl-platform` traits. |

## Workspace layout

```
Cargo.toml              workspace (resolver 2, shared [workspace.dependencies])
crates/core/            jtl-core: domain, jira client, store, sync. No UI or OS dependencies.
crates/platform/        jtl-platform: idle, lock/sleep, autostart, single instance, hotkeys, notifications, secrets
crates/app/             jira-time-logger: Slint UI (.slint files in ui/), tray, wiring (main.rs, bridge.rs)
```

Dependencies point one way: `app → platform → core` (and `app → core`). `core` never depends on Slint, Windows APIs
or `keyring`.

## Rust conventions

These adapt the user's global rules to Rust.

- **Dependency injection through traits.** Every service, repository or OS integration that logic depends on sits
  behind a trait (`JiraApi`, `Clock`, `TaskRepo`, `IdleDetector`, `SecretStore`, …), even with one implementation.
  - Inject with constructor arguments (`Arc<dyn Trait>` or generics).
  - Never build a dependency inside the code that uses it. Construct everything in `main.rs`.
  - Plain data types (DTOs, entities, value objects) don't need traits.
- **Thin glue.** Slint callbacks in `bridge.rs` only convert UI input, call a service, and map the result back to
  Slint models. All logic goes in `jtl-core` services.
- **Keep it simple.**
  - No generic base abstractions, factories or patterns until three real uses need them.
  - Prefer a function over a type hierarchy.
- **Readability.**
  - Functions do one thing (~30 lines), with at most 3 levels of nesting.
  - Use early returns and `let … else`.
  - Prefer a struct over long argument lists (>4 parameters).
  - Split files over ~300 lines.
- **Errors.**
  - `thiserror` enums in libraries, `anyhow` only in `main.rs`.
  - No `unwrap()`/`expect()` outside tests and startup invariants.
  - User-facing errors say what happened and what to do.
- **Async.** `tokio` runs on a background thread. Slint's event loop owns the main thread. Get back to the UI with
  `slint::invoke_from_event_loop` or `slint::Weak::upgrade_in_event_loop`. Never block the UI thread on I/O.
- **Time.**
  - Store instants as UTC (`chrono::DateTime<Utc>`).
  - Convert to local time only for display and for the worklog `started` field, which needs the local offset
    (`2026-12-21T09:00:00.000+1300`).
  - Timers store start timestamps, never tick counts.
- **Style.**
  - `cargo fmt` defaults.
  - `cargo clippy --all-targets -- -D warnings` must pass.
  - Rust naming conventions; no abbreviations beyond well-known ones (URL, API, HTTP, UTC, JQL).
- **Docs.** `///` doc comments on every public item in `jtl-core` and `jtl-platform`. Comments explain non-obvious
  intent. No `TODO`/`HACK`: open a GitHub issue and reference it.
- **Dependencies.** Add them to `[workspace.dependencies]` with a pinned minor version. Justify any new one in the
  PR or commit message. Prefer rustls over OpenSSL.

## Storage and security

- **SQLite** via `rusqlite` (bundled) with `rusqlite_migration`.
  - Always use parameterised queries, never string-built SQL.
  - Migrations are append-only.
- **Secrets.** The API token lives only in the OS credential store (`keyring`).
  - Never write it to SQLite, config files or logs.
  - The logger redacts the `Authorization` header.
- **No telemetry.** The only network traffic is to the user's own Jira site, or the Atlassian gateway for scoped tokens.
- **Never post twice.**
  - Posting snapshots segments into a `worklog` row and links them in one transaction.
  - The outbox retries with backoff.

## Jira API facts (checked 2026-12-21)

- Search uses `GET`/`POST /rest/api/3/search/jql`, paged with `nextPageToken`. The old `/rest/api/3/search` has
  been removed.
- `POST /rest/api/3/issue/{key}/worklog`:
  - Send `timeSpentSeconds` (never together with `timeSpent`).
  - `started` includes the local offset.
  - `comment` is an ADF document.
  - `adjustEstimate`, `newEstimate` and `reduceBy` are query parameters.
- Look up a scoped token's cloud ID from `https://{site}.atlassian.net/_edge/tenant_info`. Confirm this before
  relying on it.
- Respect `429 Retry-After`. The issue poll interval is at least 1 minute.

## Testing

- Tests encode why the behaviour matters. A test that can't fail when the business rule changes is wrong.
- `jtl-core` logic gets unit tests with a fake `Clock` and fake repos. Priorities:
  - duration formatting and rounding
  - midnight split
  - idle trim
  - `started` offset formatting around daylight-saving changes
  - single ↔ multiple mode switching
  - a post never sends the same segment twice
  - sync never removes an issue that has unposted time
- The Jira client is tested against `wiremock`: 401, 403, 429, timeouts, and classic vs scoped token routing.
- Repositories are tested against a temporary SQLite file, with the real migrations applied.
- Run everything with `cargo test --workspace`. Report skipped or failing tests plainly.

## UI rules (details in `PLAN.md` section 5.8)

- Keyboard first: visible focus, shortcuts shown next to their actions, dialogs trap focus and close on Esc.
- Times are edited with hour (0–12) and minute (00–59) pickers (`ComboBox`), never free text.
- Never colour alone; text at least 12 px; contrast at least 4.5:1; clickable targets at least 24×24 px.
- Colours, spacing and type come from one Slint `global Theme` with light and dark values. No hex values in
  components.
- Deleting a posted worklog shows Undo for 8 s before the `DELETE` is sent.

## Workflow constraints

- Don't commit, push, or create the GitHub repo unless the user asks.
- The user's settings block writing `.github/workflows/*`. Draft CI workflows in `docs/ci/` and ask the user to copy
  them in.
- Work phase by phase (`PLAN.md` section 7). At the end of each phase, say what was done, what was verified, and
  what's left.
- Shared memory: follow the AgentMemory protocol in the user's global CLAUDE.md. Start from
  `D:\Dev\AgentMemory\Projects\JIRATimeLogger\INDEX.md`.
