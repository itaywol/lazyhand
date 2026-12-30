# AGENTS.md

Guidance for coding agents working in this repo. Humans: see [CONTRIBUTING.md](.github/CONTRIBUTING.md).

## Repo map

- `crates/lazyhand-cli` — `lazyhand` binary and commands (`init`, `new`, `check`, `test`, `run`, `tui`, `graph`, `workflow`, `completions`, `setup`, `daemon`, …). `new` templates live in `templates/` and are embedded with `include_str!`. The workspace TUI is in `src/commands/tui/`. `daemon` is behind the `daemon` Cargo feature (on by default). A build without it hides the command and reports `daemon is not included in this build (rebuild with --features daemon)`.
- `crates/lazyhand-daemon` — hot-loaded workflow registry and the `lazyhand daemon` HTTP/SSE API.
- `crates/lazyhand-runtime` — embedded Lua runtime (Lua 5.5 by default, `lua54` feature), capabilities, REPL, test runner
- `crates/lazyhand-format` — `manifest.yaml`, `lazyhand.toml` workspace, prompts, overlays, graph, `lazyhand spec`
- `crates/lazyhand-policy` — permissions, grants, approvals, interactions, limits
- `crates/lazyhand-channels` — remote approval channels (Telegram). Optional; the CLI `telegram` feature is on by default
- `crates/lazyhand-providers` — model providers
- `crates/lazyhand-mcp` — MCP client, lockfile, drift checks
- `crates/lazyhand-secrets` — secret resolution, keychain/file store, redaction
- `crates/lazyhand-telemetry` — traces, events, graph projector, OpenTelemetry export
- `crates/lazyhand-testkit` — helpers for Rust tests
- `examples/ci-issue-triage` — recommendation-only GitHub issue triage workspace; the workflow lives under `workflows/ci-issue-triage/` and is run by `.github/workflows/issue-triage.yml`
- `examples/templates` — symlink to `crates/lazyhand-cli/templates`
- `assets/lua/lazyhand.d.lua` — LuaLS typings; `assets/lua/lazyhand/test.lua` — `require("lazyhand.test")`
- `assets/schema/manifest.schema.json`, `assets/schema/lazyhand.toml.schema.json` — schemas copied by `init`, `new`, `init-lsp`, and `setup`
- `docs/docs.json` and `docs/**/*.mdx` — Docs7 / Mintlify documentation; `docs/man/` — CLI and Lua man pages
- `assets/brand/` — README banners and Braille mascot frames used by the CLI (`crates/lazyhand-cli/src/brand.rs`)
- `flake.nix` — Nix package, app, overlay, package check, and dev shell (`nix build`, `nix flake check`, `nix develop`); NixOS and Home Manager modules live in `nix/modules/`
- `scripts/install.sh`, `scripts/install.ps1` — release installers
- `packaging/` — nFPM `.deb`/`.rpm` config, package-manager manifests rendered on release, and `packaging/docker/Dockerfile`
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
python3 scripts/check-docs-json.py
```

## Where to edit

- CLI flags and subcommands: `crates/lazyhand-cli/src/cli.rs` and `src/commands/`.
- TUI: start in `crates/lazyhand-cli/src/commands/tui/`. Layout is `layout.rs` / `ui.rs`, screens are `screens/`, header and footer are `chrome/`, keys are `keymap.rs`, behavior is `app/actions.rs`, panes are `panes/`. See [CONTRIBUTING.md](.github/CONTRIBUTING.md).
- Templates: edit `crates/lazyhand-cli/templates/<name>/` and the matching `include_str!` lists in `src/commands/new.rs`. Workflow files live under `workflows/root/`; `lazyhand.toml`, `.gitignore`, and `README.md` stay at the template root. The default template is `self-evolving-workflow`.
- Manifest schema: keep `assets/schema/manifest.schema.json` in sync with `generate_manifest_schema()` (`committed_manifest_schema_matches_generator`).
- Lua API: update `assets/lua/lazyhand.d.lua` with capability changes.
- User-facing behavior: follow [Doc sync](#doc-sync).
- New backends, channels, capabilities, or transports: implement the matching trait in [Architecture](#architecture). Do not add a parallel registry in the CLI or TUI.

## Doc sync

Docs are published to https://lazyhand.ai/docs (auto-rebuilt from `main` by Docs7).

| Change | Update |
| --- | --- |
| CLI flags or subcommands | `docs/reference/cli.mdx`, `docs/man/lazyhand.1` |
| TUI keys, panes, or palette commands | `docs/guides/tui.mdx`, `docs/man/lazyhand.1` |
| Lua capabilities or host API | `assets/lua/lazyhand.d.lua`, `docs/reference/lua-api.mdx`, `docs/man/lazyhand-lua.7` |
| `manifest.yaml` or `lazyhand.toml` fields | `assets/schema/*.schema.json`, `docs/reference/configuration.mdx` |
| Workflows, grants/approvals, providers/secrets, daemon/workspaces | matching `docs/concepts/*.mdx` |
| Nix flake or modules | `docs/guides/nix.mdx` |
| Install methods or release assets | `docs/installation.mdx`, `docs/reference/releasing.mdx`, and the `README.md` install block (keep `README.md` to pitch, demo, install, and docs CTA) |
| Adding, removing, or renaming any `docs/**/*.mdx` page | `docs/docs.json` navigation; add a redirect in `docs/docs.json` if an existing slug moved |

## Architecture

Plug new features into these extension points. Later work should implement the same trait.

| Concern | Plug in here | Configured by |
| --- | --- | --- |
| Secrets | `SecretProvider` (`crates/lazyhand-secrets/src/provider.rs`) | `[secrets]` in `lazyhand.toml` |
| Approvals and prompts | `InteractionChannel` (`crates/lazyhand-policy/src/interaction.rs`); TUI, Telegram, and later channels implement it | `[approvals]`, `[approvals.telegram]`, manifest `approvals` |
| Permissions | `PolicyEngine`, grants, and deny verdicts in `lazyhand-policy` | manifest grants, limits, and approvals |
| Lua host APIs | `Capability` (`crates/lazyhand-runtime/src/capabilities.rs`) | workflow manifest |
| Model backends | `DecisionProvider` / `AgentBackend` (`lazyhand-providers`) | `[providers.<alias>]` |
| Daemon auth | `DaemonAuthenticator` (`crates/lazyhand-daemon/src/auth.rs`) | `[daemon.auth]` |
| Local vs remote | in-process runtime, or `RemoteClient` (`crates/lazyhand-cli/src/remote/`) against the daemon `/v1` HTTP/SSE API | `[daemon]` |

Crate direction: `lazyhand-secrets` has no internal crate dependencies. Library crates may depend on lower crates (`format`, `secrets`, `policy`, and so on). `lazyhand-cli`, the TUI, and the daemon are presentation layers. Keep shared domain logic and structured results in the library crates so every surface reuses them. Library crates must not depend on `lazyhand-cli` or `lazyhand-daemon`.

### Abstraction ownership and thin surfaces

When adding a feature, variant, or component would scatter branching or special-case handling across callers, or would expose misaligned callers, do a small refactor first so the component owns its setup and behavior behind a shared abstraction. Then build the feature on that abstraction. Callers stay thin instantiators and consumers.

Domain behavior such as run setup, path resolution, typed events and severities, and provider or preset setup lives in shared core abstractions. CLI, TUI, daemon, and any future GUI stay thin adapters and presenters that consume that core.

### New core feature checklist

Before opening a PR, the change should answer:

1. Which trait or extension point does it implement?
2. Which config table configures it?
3. How does it use permissions, secrets, and channels?
4. Which tests cover denial and error paths?

Keep the PR to one concern. Prefer existing code and popular, well-maintained crates. Shape the abstraction so the next feature can implement the same trait.

## Standards

- Rust 1.91+, edition 2024. `rust-toolchain.toml` tracks stable. Vendored Lua needs a C compiler.
- Rust 2018+ module layout (`foo.rs` + `foo/*.rs`); never `mod.rs`. `crates/lazyhand-cli/src/remote/mod.rs` is legacy; do not copy it.
- Keep production files cohesive. When a non-test file grows past about 600–800 lines, split it along a clear responsibility boundary instead of appending to it.
- Tight `pub(crate)`; prefer `std` and existing dependencies.
- No narrative comments.
- Conventional Commits. PR titles are checked by `.github/workflows/pr-title.yml`. Small focused PRs.

## Testing

- Prefer integration and end-to-end tests over redundant, low-signal unit tests.
- Cover each behavior with a few representative good inputs and a few representative bad or edge inputs. Do not repeat the same assertion across tests.
- Share helpers and fixtures (`lazyhand-testkit`, crate test modules) instead of copying setup.

## Issue workflow

1. **Search first, open and closed.** Try several keywords:
   `gh issue list --state all --search "<keywords>"` and `gh pr list --state all --search "<keywords>"`.
2. **Found a match?** Comment there with any new information. Do not open a duplicate. If it is closed and still reproduces, say so on that issue.
3. **No match?** File one issue per problem. Split unrelated problems.
4. Include: exact version (`lazyhand --version`, or the commit SHA if built from source), a minimal repro, expected vs actual behavior, and logs only if short and relevant.
5. Never include secrets, tokens, or private paths in issues, logs, or commits.

## Pull requests

PR titles must follow Conventional Commits. Reference the issue (`Closes #N`), keep the diff to one concern, and fill in [`.github/pull_request_template.md`](.github/pull_request_template.md) honestly: do not tick a box for a check you did not run. Update docs when behavior changes; add a test when behavior changes.
