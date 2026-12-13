# Lazyhand

Lazyhand is a Rust runtime for running hand-written Lua harnesses under explicit permissions, resource limits, and approval rules. It provides typed `judge()` model calls, secret references by name, and structured OpenTelemetry traces.

## Prerequisites

- Rust toolchain (`>= 1.88`, `stable`)
- A C compiler (`cc` / `gcc` / `clang`) for building vendored Lua

## Build & Test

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
# Initialize a workspace with a starter root harness
lazyhand init [dir]

# Validate manifest, prompts, local require() modules, and Lua syntax (defaults to cwd if in a harness)
lazyhand check [harness-dir]

# Run Lua unit tests with mocked capabilities
lazyhand test [harness-dir]

# Run a harness (supports --dry-run, --stubs, --judge-fixtures, --record-judge, --hot, --step, --trace)
lazyhand run [harness-dir] --input key=value

# Inspect the most recent recorded trace
lazyhand trace last

# Start an interactive dry-run REPL for a harness
lazyhand repl [harness-dir]

# Check configured model providers
lazyhand providers doctor

# Generate LuaLS typings and manifest JSON Schema in a harness directory
lazyhand init-lsp [harness-dir]
```

See `examples/vuln-triage` for a complete runnable harness.
