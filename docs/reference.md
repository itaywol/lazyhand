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

See `examples/vuln-triage` for a complete runnable harness.
