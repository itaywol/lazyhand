# AGENTS.md

Guidance for coding agents working in this repo. Humans: see [CONTRIBUTING.md](.github/CONTRIBUTING.md).

## Repo map

- `crates/lazyhand-cli` — `lazyhand` binary and commands (`init`, `new`, `check`, `test`, `run`, `tui`, `graph`, `harness`, `completions`, `setup`, `daemon`, …). `new` templates live in `templates/` and are embedded with `include_str!`. The workspace TUI is in `src/commands/tui/`. `daemon` is behind the `daemon` Cargo feature (on by default). A build without it hides the command and reports `daemon is not included in this build (rebuild with --features daemon)`.
- `crates/lazyhand-daemon` — hot-loaded harness registry and the `lazyhand daemon` HTTP/SSE API.
- `crates/lazyhand-runtime` — embedded Lua runtime (Lua 5.5 by default, `lua54` feature), capabilities, REPL, test runner
- `crates/lazyhand-format` — `manifest.yaml`, `lazyhand.toml` workspace, prompts, overlays, workflow graph, `lazyhand spec`
- `crates/lazyhand-policy` — permissions, grants, approvals, interactions, limits
- `crates/lazyhand-channels` — remote approval channels (Telegram). Optional; the CLI `telegram` feature is on by default
- `crates/lazyhand-providers` — model providers
- `crates/lazyhand-mcp` — MCP client, lockfile, drift checks
- `crates/lazyhand-secrets` — secret resolution, keychain/file store, redaction
- `crates/lazyhand-telemetry` — traces, events, graph projector, OpenTelemetry export
- `crates/lazyhand-testkit` — helpers for Rust tests
- `examples/ci-issue-triage` — recommendation-only GitHub issue triage workspace; the harness lives under `harnesses/ci-issue-triage/` and is run by `.github/workflows/issue-triage.yml`
- `examples/templates` — symlink to `crates/lazyhand-cli/templates`
- `lua/lazyhand.d.lua` — LuaLS typings; `lua/lazyhand/test.lua` — `require("lazyhand.test")`
- `schema/manifest.schema.json`, `schema/lazyhand.toml.schema.json` — schemas copied by `init`, `new`, `init-lsp`, and `setup`
- `docs/reference.md`, `docs/man/` — CLI, workspace, and Lua API docs; `docs/releasing.md` — release process
- `assets/brand/` — README banners and Braille mascot frames used by the CLI (`crates/lazyhand-cli/src/brand.rs`)
- `flake.nix` — Nix package, app, overlay, package check, and dev shell (`nix build`, `nix flake check`, `nix develop`)
- `scripts/install.sh`, `scripts/install.ps1` — release installers
- `.cargo/deny.toml` — cargo-deny policy (auto-discovered; no `-c` needed)
- `.github/` — community health files, release-please config, workflows (CI, security, PR titles, release, issue triage)

## Check before you push

Default features use Lua 5.5. Also run the Lua 5.4 tests. CI is `.github/workflows/ci.yml`.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p lazyhand-runtime --no-default-features --features lua54
cargo test -p lazyhand-cli --no-default-features --features lua54,tui,setup,repl,telegram,onepassword
cargo check -p lazyhand-cli --no-default-features --features lua55
cargo check -p lazyhand-cli --no-default-features --features lua55,tui
cargo check -p lazyhand-cli --no-default-features --features lua55,setup,repl
cargo check -p lazyhand-cli --no-default-features --features lua55,telegram
cargo check -p lazyhand-cli --no-default-features --features lua55,telegram,onepassword
cargo check -p lazyhand-cli
cargo deny --all-features check
cargo run -p lazyhand-cli -- check examples/ci-issue-triage
cargo run -p lazyhand-cli -- test examples/ci-issue-triage
for template in crates/lazyhand-cli/templates/*; do cargo run -p lazyhand-cli -- check "$template" && cargo run -p lazyhand-cli -- test "$template"; done
nix flake check
```

## Where to edit

- CLI flags and subcommands: `crates/lazyhand-cli/src/cli.rs` and `src/commands/`.
- TUI: start in `crates/lazyhand-cli/src/commands/tui/`. Layout is `layout.rs` / `ui.rs`, keys are `keymap.rs`, behavior is `app/actions.rs`, panes are `panes/`. See [CONTRIBUTING.md](.github/CONTRIBUTING.md).
- Templates: edit `crates/lazyhand-cli/templates/<name>/` and the matching `include_str!` lists in `src/commands/new.rs`. Harness files live under `harnesses/root/`; `lazyhand.toml`, `.gitignore`, and `README.md` stay at the template root. The default template is `self-evolving-workflow`.
- Manifest schema: keep `schema/manifest.schema.json` in sync with `generate_manifest_schema()` (`committed_manifest_schema_matches_generator`).
- Lua API: update `lua/lazyhand.d.lua` with capability changes.
- User-facing CLI or Lua behavior: update `docs/reference.md` and the matching man page in `docs/man/`.

## Standards

- Rust 1.91+, edition 2024. `rust-toolchain.toml` tracks stable. Vendored Lua needs a C compiler.
- Rust 2018+ module layout (`foo.rs` + `foo/*.rs`); never `mod.rs`.
- Tight `pub(crate)`; prefer `std` and existing dependencies.
- No narrative comments. Minimal, high-signal tests.
- Conventional Commits. PR titles are checked by `.github/workflows/pr-title.yml`. Small focused PRs.

## Issue workflow

1. **Search first, open and closed.** Try several keywords:
   `gh issue list --state all --search "<keywords>"` and `gh pr list --state all --search "<keywords>"`.
2. **Found a match?** Comment there with any new information. Do not open a duplicate. If it is closed and still reproduces, say so on that issue.
3. **No match?** File one issue per problem. Split unrelated problems.
4. Include: exact version (`lazyhand --version`, or the commit SHA if built from source), a minimal repro, expected vs actual behavior, and logs only if short and relevant.
5. Never include secrets, tokens, or private paths in issues, logs, or commits.

## Pull requests

PR titles must follow Conventional Commits. Reference the issue (`Closes #N`), keep the diff to one concern, and fill in [`.github/pull_request_template.md`](.github/pull_request_template.md) honestly: do not tick a box for a check you did not run. Update docs when behavior changes; add a test when behavior changes.
