# Contributing

Thanks for helping. Keep changes small, tested, and focused.

## Before you start

**Search existing issues and PRs first, open and closed.** If one exists, comment there instead of opening a duplicate. For anything non-trivial, open an issue and agree on the approach before writing code.

## Setup

Prerequisites: Rust 1.91+ (`rust-toolchain.toml` tracks stable) and a C compiler for the vendored Lua.

```bash
git clone https://github.com/itaywol/lazyhand && cd lazyhand
cargo test --workspace
```

## Checks

All of these must pass before you open a PR:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p lazyhand-runtime --no-default-features --features lua54
cargo test -p lazyhand-cli --no-default-features --features lua54,tui,setup,repl,telegram,onepassword
cargo run -p lazyhand-cli -- check examples/ci-issue-triage && cargo run -p lazyhand-cli -- test examples/ci-issue-triage
for template in crates/lazyhand-cli/templates/*; do cargo run -p lazyhand-cli -- check "$template" && cargo run -p lazyhand-cli -- test "$template"; done
```

CI runs formatting, clippy, the workspace tests, the lua54 feature tests, the example and template checks, and a `lazyhand-cli` feature matrix (`.github/workflows/ci.yml`). Default features are `lua55`, `tui`, `setup`, `repl`, `telegram`, and `onepassword`. The `setup` feature includes both `lazyhand setup` and `lazyhand init`. The Lua 5.4 test command above keeps those optional features enabled. `cargo check -p lazyhand-cli --no-default-features --features lua55` is the minimal runner. On pull requests, `Test (lua54)` and `Test (lua55)` still report success when a change does not touch Rust-related paths, so required checks stay green. `Test (macos-15)` runs on `main` pushes and on pull requests that change Rust-related paths. Installer jobs run when `scripts/` or the CI workflow changes.

## Architecture

New features should implement an existing extension point so later work can reuse it.

| Concern | Extension point | Config |
| --- | --- | --- |
| Secret resolution | `SecretProvider` in `crates/lazyhand-secrets/src/provider.rs` | `[secrets]` |
| Approvals and input prompts | `InteractionChannel` in `crates/lazyhand-policy/src/interaction.rs` (TUI, Telegram, and future channels) | `[approvals]`, `[approvals.telegram]`, manifest `approvals` |
| Permissions | grants, limits, and deny paths in `lazyhand-policy` | workflow manifest |
| Lua capabilities | `Capability` in `crates/lazyhand-runtime/src/capabilities.rs` | workflow manifest |
| Model providers | `DecisionProvider` / `AgentBackend` in `lazyhand-providers` | `[providers.<alias>]` |
| Daemon authentication | `DaemonAuthenticator` in `crates/lazyhand-daemon/src/auth.rs` | `[daemon.auth]` |
| Local vs remote workspace | in-process runtime, or the CLI remote client against `lazyhand daemon` | `[daemon]` |

`lazyhand-secrets` stays free of internal crate dependencies. Library crates may depend on lower crates such as `lazyhand-format`, `lazyhand-secrets`, and `lazyhand-policy`. Shared domain logic belongs in those crates so `lazyhand-cli` and the TUI can consume the same structured results. Library crates must not depend on `lazyhand-cli` or `lazyhand-daemon`.

For a new core feature, say which trait it implements, which config table configures it, how it interacts with permissions, secrets, and channels, and which tests cover denial and error paths. Keep PRs to one concern. Prefer crates and code already in the workspace; when a new dependency is justified, pick a popular, well-maintained crate.

## Standards

- Rust 2018+ module layout: `foo.rs` next to `foo/*.rs`. No new `mod.rs` files. `crates/lazyhand-cli/src/remote/mod.rs` is legacy.
- Keep production files cohesive. Split a non-test file that grows past about 600–800 lines along a clear responsibility boundary.
- Keep visibility tight: `pub(crate)` unless the item is part of a crate's public API.
- Prefer `std` and dependencies already in the workspace over adding new ones.
- No narrative comments. Comment only non-obvious *why*.

## Testing

- Favor integration and end-to-end tests over redundant unit-test coverage.
- Use a few representative good inputs and a few representative bad or edge inputs. Do not duplicate the same assertion across tests.
- Share test helpers and fixtures (`lazyhand-testkit` and existing crate test modules) to keep setup small.
- Cover denial and error paths for permission, secret, and channel behavior.

## Changing the terminal UI

Start in [`crates/lazyhand-cli/src/commands/tui/`](../crates/lazyhand-cli/src/commands/tui/).

- **Screens:** `App::screen()` derives `Home`, `Launch`, or `Run` from the app state; nothing stores the current screen. `ui.rs` draws the header and footer from `chrome/` and one screen from `screens/`. `screens.rs` holds what the screens share: the sidebar, the prompt dock, and the hints.
- **Arrangement:** `layout.rs` computes regions, breakpoints, split ratios and zoom. `HomeRegions` places the summary card and graph, `View::split_launch` places the two Launch panes, and `Regions` places the graph and Activity. Change the default split ratio in `View::split_ratio` without editing a pane.
- **Appearance:** `theme.rs` defines colors, the spinner, and shared styles: `panel`, `modal`, `pill`, `keycap`, and `selected`. Use them instead of styling borders or keys in a pane. Each file in `panes/` owns its content and state. `Viewport` in `panes.rs` handles wrapping, page ranges and automatic following.
- **Graph:** `panes/graph.rs` chooses canvas or list from the same projected snapshot. Inside `panes/graph/`, change `layout.rs` for card placement and edge routing, `canvas.rs` for drawing, or `navigation.rs` for selection, panning, scale and live follow.
- **Interaction:** `keymap.rs` maps keys to actions and supplies the footer, the summary card's actions, and the command palette. Add behavior in `app/actions.rs`, not in the terminal loop. CLI commands in the palette live in `commands.rs` and call the same check, test, new, doctor, and draft helpers as the CLI. `modals/` owns the content of pickers, forms, and prompts, and the screens decide where it goes; `editor.rs` handles text editing and masking.
- **Mouse:** while drawing, each pane records what is at each position in the `HitMap` in `mouse.rs`, and `mouse::handle` turns an event at that position into an existing action or selection change. When you add a clickable row, record a `Target` for it, and never let a click answer a prompt.
- **Runtime boundary:** `session.rs` forwards events and interaction requests. `app.rs` applies updates to the panes. Keep rendering independent of the terminal backend and policy decisions out of the UI.

Run `cargo test -p lazyhand-cli --lib commands::tui` for in-memory rendering, keyboard, and mouse tests (screens are in `tests/screens.rs`, the header and footer in `tests/chrome.rs`, the mouse in `tests/mouse.rs`), and `cargo test -p lazyhand-cli --test control_plane` for CLI and terminal behavior.

## Commits and PRs

- PR titles must follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`), enforced by [`.github/workflows/pr-title.yml`](workflows/pr-title.yml).
- PRs are squash-merged into `main` using the PR title as the commit subject, so `release-please` derives version bumps and `CHANGELOG.md` entries directly from PR titles (`feat:` for features, `fix:` for bug fixes, `!` or `BREAKING CHANGE:` for breaking changes).
- One focused change per PR. Link the issue with `Closes #123`.
- Update docs when behavior changes; add a test when behavior changes.

## For AI agents

Read [AGENTS.md](../AGENTS.md). In short: search open and closed issues and PRs before filing, comment on an existing one instead of duplicating, file one problem per issue with a minimal repro and exact version, and run the checks above before pushing.

## License

By contributing you agree your contribution is licensed under [Apache-2.0](../LICENSE), as in Section 5 of that license.
