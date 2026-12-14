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
lazyhand run [target] [value]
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

## Positional value

```bash
lazyhand run
lazyhand run <target>
lazyhand run "<value>"
lazyhand run <target> "<value>"
```

- No positional uses the harness in the current directory (or a parent harness, stopping at the workspace root).
- The first positional is a harness when that path exists or it is a workspace member name. `lazyhand run demo` runs the member `demo`.
- Otherwise one positional is the value of the only input on the harness in the current directory. The directory must be a harness, and that harness must declare exactly one input, under any name. `lazyhand run "check git status"` fills that input.
- If the current directory is not a harness, or the harness declares no inputs or more than one, the command fails, names the declared inputs, and tells you to use `--input name=value`.
- `lazyhand run <target> <value>` requires that target harness to declare exactly one input.
- A positional value together with `--input` for that same input is an error.

See `examples/vuln-triage` for a complete runnable harness.

## Run errors

A Lua error or an uncaught capability error finishes the run with status `error`. `lazyhand run` prints that error, exits non-zero, and still writes `runs/<run_id>.jsonl` and `.lazyhand/last-trace.jsonl`.

Inside a harness, `pcall` around `fs`, `shell`, `http`, `judge`, `agent.run`, and `harness.run` receives a table:

```lua
{
  kind = "denied", -- capability_error, child_failed, timeout, or limit
  message = "permission denied for fs.read (...): ...",
  target = "/abs/path/secret.txt", -- when known
  span_id = "span id", -- when known
  run_id = "run id", -- when known
}
```

`tostring` on that table is `message`. A child that fails while running raises `kind = "child_failed"` with that child's `run_id`; the parent trace still contains the child run span with status `error`. Denials before the child starts, such as `_drafts/` or `max_depth`, still return a result table.
