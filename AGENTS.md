# AGENTS.md

Guidance for coding agents working in this repo. Humans: see [CONTRIBUTING.md](CONTRIBUTING.md).

## Repo map

- `crates/lazyhand-cli` — `lazyhand` binary, commands, `init` environment setup, `new` project templates under `templates/`, `completions`, and `setup`
- `crates/lazyhand-runtime` — Lua runtime, capabilities, test runner
- `crates/lazyhand-format` — manifest, prompts, workspace, graph
- `crates/lazyhand-policy` — permissions, approvals, limits
- `crates/lazyhand-providers` — model providers
- `crates/lazyhand-mcp` — MCP client, lockfile, drift checks
- `crates/lazyhand-secrets`, `-telemetry`, `-testkit` — secrets, OpenTelemetry traces, test helpers
- `examples/ci-issue-triage` — Lazyhand-evolved recommendation-only GitHub issue triage harness running in CI
- `lua/`, `schema/` — editor typings and manifest schema
- `docs/reference.md` — CLI and workspace reference

## Check before you push

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p lazyhand-runtime --no-default-features --features lua54
cargo test -p lazyhand-cli --no-default-features --features lua54
for template in crates/lazyhand-cli/templates/*; do cargo run -p lazyhand-cli -- check "$template" && cargo run -p lazyhand-cli -- test "$template"; done
```

## Standards

- Rust 2018+ module layout (`foo.rs` + `foo/*.rs`); never `mod.rs`.
- Tight `pub(crate)`; prefer `std` and existing dependencies.
- No narrative comments. Minimal, high-signal tests.
- Conventional Commits; small focused PRs.

## Issue workflow

1. **Search first, open and closed.** Try several keywords:
   `gh issue list --state all --search "<keywords>"` and `gh pr list --state all --search "<keywords>"`.
2. **Found a match?** Comment there with any new information. Do not open a duplicate. If it is closed and still reproduces, say so on that issue.
3. **No match?** File one issue per problem. Split unrelated problems.
4. Include: exact version (`lazyhand --version`, or the commit SHA if built from source), a minimal repro, expected vs actual behavior, and logs only if short and relevant.
5. Never include secrets, tokens, or private paths in issues, logs, or commits.

## Pull requests

Reference the issue (`Closes #N`), keep the diff to one concern, and fill in the PR template honestly: do not tick a box for a check you did not run.
