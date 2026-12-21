# Contributing

Thanks for helping. This file covers how the code is laid out and what a change needs before it's merged.

## Layout

```
crates/core/       jtl-core: domain logic, Jira client, SQLite storage. No UI or OS dependencies.
crates/platform/   jtl-platform: OS integration (credential store, browser, and later idle, tray, hotkeys).
crates/app/        jira-time-logger: the Slint UI (ui/*.slint) and the wiring (main.rs, bridge.rs).
```

Dependencies point one way: `app → platform → core`, and `app → core`.

[`PLAN.md`](PLAN.md) is the source of truth for scope, data model, Jira endpoints and UX rules.

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All three must pass. One test writes to the real OS credential store, so it's skipped by default. Run it with
`cargo test -p jtl-platform -- --ignored`.

## Conventions

- **Traits for dependencies.** Services, repositories and OS integrations sit behind traits, even with one
  implementation, so logic can be tested with fakes. Construct everything in `main.rs`.
- **Thin UI glue.** `bridge.rs` converts UI input, calls a service and maps the result back. Logic goes in `jtl-core`.
- **Errors.** `thiserror` enums in the libraries; `anyhow` only in `main.rs`. No `unwrap()`/`expect()` outside tests.
  Messages shown to users say what happened and what to do.
- **Never block the UI thread.** I/O runs on the tokio runtime; results come back with
  `slint::Weak::upgrade_in_event_loop`.
- **Time.** Store instants as UTC. Convert to local time only for display and for the worklog `started` field.
- **SQL.** Parameterised queries only. Migrations are append-only: add a new file, never edit an old one.
- **Secrets.** The API token lives only in the OS credential store. Never log it or write it to disk.
- **UI.** Colours, spacing and type come from the `Theme` global in `crates/app/ui/theme.slint`; no hex values in
  components. Keyboard first, text at least 12 px, contrast at least 4.5:1, never colour alone.
- **Tests** say why the behaviour matters. A test that can't fail when the rule changes isn't useful.
- **Docs.** `///` comments on every public item in `jtl-core` and `jtl-platform`. No `TODO` comments; open an issue.
- **Dependencies** go in `[workspace.dependencies]` with a pinned minor version. Say why in the pull request.

## Commits

Use [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`,
`chore:`).

## Licence

By contributing, you agree that your contributions are licensed under the MIT licence.
