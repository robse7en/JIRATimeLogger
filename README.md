<div align="center">

# JIRA Time Logger

**A small, fast desktop app for logging time to Jira Cloud.**

JIRA Time Logger sits in your system tray, picks up the issues you're working on, runs timers and
posts native Jira worklogs. Enter time against any day, keep working offline, and it never posts the
same time twice. Pure Rust with a [Slint](https://slint.dev) UI: one native executable, no browser
engine, no telemetry.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows-lightgrey)
![Status](https://img.shields.io/badge/status-early%20development-orange)
![Rust](https://img.shields.io/badge/rust-1.96%2B-orange)

[Status](#status) · [Why](#why-jira-time-logger) · [Features](#features) · [Quick start](#quick-start) · [Connecting to Jira](#connecting-to-jira) · [Privacy and security](#privacy-and-security) · [Documentation](#documentation)

<img src="docs/assets/settings-dark.png" alt="The JIRA Time Logger settings page in the dark theme: the Jira connection card with site, email and API token fields, a Classic or Scoped token choice, and Save and Test connection buttons" width="760">

</div>

## Status

> **Early development (phase 1 of the [plan](PLAN.md)).** You can add issues, run timers, enter time on
> any date and post worklogs to Jira Cloud, with an outbox that retries when you're offline. In
> Progress issues aren't added automatically yet (phase 2).

| Phase | What it adds | State |
|---|---|---|
| 0. Scaffold | Settings, OS credential store, Test connection for classic and scoped tokens | ✅ Done |
| 1. MVP | Add issues, timers, manual entries on any date, post worklogs, outbox with retry, tray | 🧪 Built, in testing |
| 2. Sync and views | In Progress issues added automatically, daily view, posted history, review and post all | Planned |
| 3. UX polish | Idle and lock handling, global hotkeys, command palette, reminders, autostart, mini mode | Planned |
| 4. Release | Auto-transition, git branch awareness, CSV export, Windows installer, first public release | Planned |

See [`PLAN.md`](PLAN.md) section 7 for the full roadmap.

## Why JIRA Time Logger?

Logging time in the Jira web UI is slow, and it's easy to forget until the end of the week.

- **It's always there.** It lives in the tray, so a timer is one click away.
- **Your issues are already loaded.** In Progress issues are added automatically from a JQL filter you
  can change.
- **Native worklogs, nothing else.** It posts ordinary Jira worklogs. No add-on, plugin or Tempo
  licence needed.
- **Safe to retry.** Time is snapshotted into a worklog record before it's sent, and a failed post is
  retried from an outbox, so a flaky connection never doubles your hours.
- **Light.** A single native executable with a local SQLite file. No Electron, no web server.

## Features

| | |
|---|---|
| 🔐 **Jira Cloud sign-in** | Email and API token, classic or scoped. The token lives in the OS credential store. *(available)* |
| 📋 **Your issues** | Add an issue by key or URL, or pick it from suggestions as you type *(available)*. In Progress issues appear automatically *(phase 2)*. |
| ⏱️ **Timers** | One running timer at a time by default, or several at once if you prefer. After a crash, you choose what happens to timers that were running. *(available)* |
| 🗓️ **Manual entries** | Add time to any date with hour and minute pickers. Edit or delete unposted time before it's sent. *(available)* |
| 📤 **Worklogs and outbox** | Post native worklogs, or send an issue's unposted time in one click; each day's time is posted on its own date. Queued and retried with backoff when offline, never posted twice. *(available)* |
| 🖥️ **System tray** | Closing the window keeps the app in the tray; start and stop recent issues from its menu. *(available)* |
| ⌨️ **Keyboard first** | Every action reachable from the keyboard, with visible focus. Global hotkeys and a command palette *(phase 3)*. |
| 🌗 **Light and dark** | Follows your Windows theme. |

## Quick start

**Download:** get `jira-time-logger-v0.1.0-windows-x64.exe` from the
[latest release](https://github.com/robse7en/JIRATimeLogger/releases/latest) and run it. There's no
installer yet. The exe isn't code-signed, so Windows SmartScreen may warn you the first time: choose
**More info**, then **Run anyway**.

**Or build it from source:**

```sh
git clone https://github.com/robse7en/JIRATimeLogger.git
cd JIRATimeLogger
cargo run -p jira-time-logger
```

You need a stable Rust toolchain, 1.96 or newer, from [rustup](https://rustup.rs). On Windows use
the MSVC toolchain (Visual Studio Build Tools with the C++ workload).

To build the standalone executable:

```sh
cargo build --release -p jira-time-logger
# target/release/jira-time-logger.exe
```

The executable is a single file. It needs the Microsoft Visual C++ runtime, which most Windows PCs
already have. It keeps its settings in a SQLite database in your local app
data folder (`%LOCALAPPDATA%\JIRA Time Logger` on Windows).

## Connecting to Jira

On first launch the app opens Settings. You need your Jira Cloud site, the email address of your
Atlassian account, and an [API token](https://id.atlassian.com/manage-profile/security/api-tokens).

1. Enter your site, for example `yourcompany.atlassian.net`.
2. Enter your email and paste the token. *Create a token ↗* opens Atlassian's token page.
3. Choose the token type:
   - **Classic:** requests go straight to your site.
   - **Scoped:** requests go through the Atlassian API gateway (`api.atlassian.com`), the only place
     scoped tokens work. The app looks up your site's cloud ID for you.
4. Click **Test connection**, then **Save**. The main window shows *Connected as* your name.

## Privacy and security

- **No telemetry.** The only network traffic is to your own Jira site, or to the Atlassian API
  gateway if you use a scoped token.
- **The token stays in the credential store.** It's kept in Windows Credential Manager and never
  written to the database, a config file or a log.
- **Your data stays local.** Timers and entries are kept in a SQLite file on your machine until you
  post them.

## Documentation

| Document | What's in it |
|---|---|
| [`PLAN.md`](PLAN.md) | Scope, architecture, data model, Jira endpoints, UX rules and the phase plan |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | Repository layout, the fmt, clippy and test gate, conventions |
| [`CLAUDE.md`](CLAUDE.md) | Decisions and conventions for AI coding agents working on the code |

## Contributing

Issues and pull requests are welcome. Before you open a pull request, run:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

To try the app against a test site without touching your own setup, set `JTL_PROFILE` (letters,
digits and dashes). The profile gets its own database, credential store entry and running copy:

```sh
JTL_PROFILE=test cargo run -p jira-time-logger
```

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the layout and conventions.

## License

JIRA Time Logger is © 2026 Rob Rodolfo, released under the [MIT License](LICENSE). The UI is built
with Slint under its [royalty-free licence](https://slint.dev/terms-and-conditions), which is why the
About screen shows the Slint attribution.

This project is not affiliated with, endorsed by or sponsored by Atlassian. Jira and Atlassian are
trademarks of Atlassian Pty Ltd.
