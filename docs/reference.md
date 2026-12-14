# Reference

## Build and test

Prerequisites: Rust `>= 1.91` (see `rust-version` in `Cargo.toml`) and a C compiler (`cc` / `gcc` / `clang`) for the vendored Lua.

```bash
cargo test --workspace
```

Code coverage (requires `cargo-llvm-cov` and `llvm-tools-preview`):

```bash
cargo cov
```

Install the CLI locally:

```bash
cargo install --path crates/lazyhand-cli
```

## Usage

```bash
# Initialize a workspace with the root harness at `.` next to lazyhand.toml
lazyhand init [dir]

# List workspace harness members (name + relative path)
lazyhand harness list

# Target any harness by path, workspace member name, or omit when inside a harness directory
lazyhand check [target]
lazyhand test [target]
lazyhand run [target] [task]
lazyhand run [target] --input key=value
lazyhand graph [target]
lazyhand repl [target]
lazyhand init-lsp [target]

# Inspect the most recent recorded trace
lazyhand trace last

# Check configured model providers
lazyhand providers doctor
```

## Workspaces

`lazyhand.toml` declares workspace harness members under `[workspace]` (paths or single-segment `*` globs, relative to `lazyhand.toml`):

```toml
[workspace]
harnesses = [".", "harnesses/*"] # or flat: [".", "scraper", "triage"] / ["*"]
promote_to = "harnesses"         # destination for `lazyhand harness promote <name>`
```

When `[workspace].harnesses` is omitted, workspaces default to `harnesses/*`. Promoting a draft outside the configured globs appends its path to `[workspace].harnesses`.

## Approvals

`lazyhand run` picks an approval channel in this order:

1. `--approve deny|allow|terminal|<script>` wins, including when there is no TTY.
2. Otherwise, if `lazyhand.toml` sets `[approvals] channel = "terminal"` and both stdin and stdout are terminals, the run prompts in the terminal.
3. Otherwise approval requests are denied. A `terminal` setting with no TTY prints one line and denies, so CI and other headless runs stay closed.

```toml
[approvals]
channel = "terminal" # or "deny"
```

`lazyhand init` writes `channel = "terminal"`. With no `[approvals]` table, runs deny. `--approve allow` and `--approve deny` still override the file.

## Positional task

```bash
lazyhand run
lazyhand run <target>
lazyhand run "<task>"
lazyhand run <target> "<task>"
```

- No positional uses the harness in the current directory (or a parent harness, stopping at the workspace root).
- The first positional is a harness when that path exists or it is a workspace member name. `lazyhand run demo` runs the member `demo`, not a task named `demo`.
- One positional that is not a path (`/`, `\`, `.`, or `..`) and not a member is the `task` input when the current harness declares `task`. `lazyhand run "check git status"` is `--input task="check git status"` on that harness.
- A path that does not exist is still a missing harness, not a task (`lazyhand run ./missing`).
- `lazyhand run <target> <task>` requires the first value to name a harness and the harness to declare `task`.
- A positional task together with `--input task=` is an error. Other inputs stay on `--input`.

See `examples/vuln-triage` for a complete runnable harness.
