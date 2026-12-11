# Lazyhand

Lazyhand is a Rust runtime for running hand-written **Lua 5.5** harnesses under explicit permissions, limits, and approvals, with typed `judge()` model calls, secrets by name, and OpenTelemetry traces.

## Features in the first foundation

- **Embedded Lua 5.5** (`mlua 0.12.3`, vendored; also builds and tests with `lua54` via feature flag).
- **Strict mode on by default**: removes direct `io`, `debug`, dangerous `os.*` functions, `package.loadlib`, native loaders, and bytecode loading; supports `require` for splitting harnesses into pure-Lua modules inside the harness folder. Turning strict mode off (`strict: false` or `--no-strict`) requires approval.
- **Pre-`main` config resolution with narrowing**: `harness.config{}` runs in a config phase before `harness.main`. Lua may only tighten manifest limits/grants; any loosening or incomparable override is rejected before the run starts.
- **Policy engine & limits**: explicit deny -> grants (`once` or `ongoing`, `when` conditions matched on canonicalized paths and `which`-resolved programs) -> approval rules (`terminal`, `scripted`, `deny`, `allow`) -> default deny. Supports `limits.limitRuntimeHosts` (default `false`) to also check provider hosts against `limits.hosts`.
- **Typed `judge()` & prompt templates**: Markdown prompts with YAML front matter (`noul`, `choice`, `score` questions), single-pass `{{ var }}` substitution, `<input name="...">...</input>` data markers with closing-marker neutralization, per-input size limits, and `sensitive: true` censoring across logs, traces, error messages, and recorded fixtures.
- **Decision providers**:
  - `mock` (in-memory & `--judge-fixtures` / `--record-judge` with stale-fixture detection)
  - `systemone` (TypeSafe Jev and other System One models, with native probabilities)
  - `ollama` (local Ollama `/api/chat` with JSON-schema `format`, default `http://127.0.0.1:11434` for WSL)
  - `openai_compat` (OpenRouter, Groq, Gemini OpenAI endpoint, OpenCode, etc.)
- **Secrets by name**: `Secret` (zeroized, prints `[redacted]`), `EnvSecretProvider`, opaque `secrets.ref()` / `secrets.bearer()` handles in Lua, and automatic `Redactor` scrubbing.
- **Telemetry**: structured spans (`lazyhand.run`, `lazyhand.step`, `lazyhand.capability`, `lazyhand.judge`, `lazyhand.approval`, `lazyhand.module`), console tree printer, JSON-lines export (`lazyhand trace last`), and OpenTelemetry OTLP / stdout exporters.
- **Developer experience**: `check`, `check --watch`, `run`, `run --dry-run`, `run --hot`, `run --step`, `test`, `trace`, `repl`, `providers doctor`, `init-lsp`, and `schema`.

## Workspace layout

```text
crates/
  lazyhand-format/     Manifest, HarnessPackage, PromptTemplate, config merge, YAML wrapper, JSON Schema
  lazyhand-secrets/    SecretProvider, zeroized Secret, EnvSecretProvider, Redactor
  lazyhand-telemetry/  Span recorder, console tree printer, JSONL, OpenTelemetry OTLP/stdout
  lazyhand-policy/     Action, PolicyEngine, grants/when, PathResolver, ApprovalChannel, Limits/HostEnforcer
  lazyhand-providers/  DecisionProvider trait, mock, systemone, ollama, openai_compat, user config, doctor
  lazyhand-runtime/    mlua engine (Lua 5.5/5.4), strict mode, capabilities, Lua test runner, file watcher
  lazyhand-testkit/    TempHarness builder, MockProvider/ScriptedChannel helpers, InMemoryTrace assertions
  lazyhand-cli/        `lazyhand` CLI binary
lua/
  lazyhand.d.lua       LuaLS type annotations
  lazyhand/test.lua    Built-in Lua test API (`require("lazyhand.test")`)
schema/
  manifest.schema.json Generated JSON Schema for manifest.yaml
examples/
  vuln-triage/         End-to-end vulnerability triaging example harness
```

## Building and running in WSL (Ubuntu / Linux)

### Prerequisites

1. Rust stable toolchain (`>= 1.88`; `rust-toolchain.toml` selects `stable`):
   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```
2. A C compiler for vendored Lua 5.5 (`cc` / `gcc` or `clang`):
   ```bash
   sudo apt-get update && sudo apt-get install -y build-essential pkg-config
   ```

### Build and test

```bash
# Build the workspace and run all offline Rust unit, property, wiremock, and CLI tests
cargo test --workspace

# Optional: verify Lua 5.4 compatibility build
cargo test -p lazyhand-runtime --no-default-features --features lua54
cargo test -p lazyhand-cli --no-default-features --features lua54

# Install `lazyhand` locally (or invoke via `cargo run -p lazyhand-cli -- ...`)
cargo install --path crates/lazyhand-cli
```

### Quick start with the `vuln-triage` example (offline, no API keys needed)

```bash
# 1. Static validation (manifest, prompts, require modules, Lua 5.5 syntax)
cargo run -p lazyhand-cli -- check examples/vuln-triage

# 2. Run the Lua test suite with mocked shell, judge, and approval channels
cargo run -p lazyhand-cli -- test examples/vuln-triage

# 3. Dry-run with canned shell stubs, recorded judge fixtures, and live console trace
cargo run -p lazyhand-cli -- run examples/vuln-triage \
  --input repo=examples/vuln-triage/fixtures/sample-repo \
  --dry-run \
  --stubs examples/vuln-triage/tests/fixtures/stubs.yaml \
  --judge-fixtures examples/vuln-triage/tests/fixtures/judge \
  --approve deny \
  --trace console

# 4. Inspect the last recorded trace
cargo run -p lazyhand-cli -- trace last

# 5. Live feedback loop while editing
cargo run -p lazyhand-cli -- check examples/vuln-triage --watch

# 6. Hot reload loop while editing (cancels and re-runs on changes; ignores ./work)
cargo run -p lazyhand-cli -- run examples/vuln-triage \
  --input repo=examples/vuln-triage/fixtures/sample-repo \
  --dry-run \
  --stubs examples/vuln-triage/tests/fixtures/stubs.yaml \
  --judge-fixtures examples/vuln-triage/tests/fixtures/judge \
  --approve deny \
  --hot

# 7. Generate LuaLS annotations and JSON Schema for editor support
cargo run -p lazyhand-cli -- init-lsp examples/vuln-triage
```

### Configuring providers (`~/.config/lazyhand/lazyhand.toml`)

Lazyhand defaults to Ollama at `http://127.0.0.1:11434` (same WSL distro). Override with `LAZYHAND_PROVIDER_OLLAMA_URL`, `OLLAMA_HOST`, or `~/.config/lazyhand/lazyhand.toml`:

```toml
[providers.ollama]
kind = "ollama"
base_url = "http://127.0.0.1:11434"
model = "gpt-oss:20b"

[providers.jev]
kind = "systemone"
base_url = "https://opencode.ai/inference/systemone/v1/systemone"
model = "jev-1.14"
api_key = { secret = "OPENCODE_API_KEY" }

[providers.groq]
kind = "openai_compat"
base_url = "https://api.groq.com/openai/v1"
model = "openai/gpt-oss-20b"
api_key = { secret = "GROQ_API_KEY" }
```

Check provider reachability and WSL Ollama networking diagnostics:

```bash
cargo run -p lazyhand-cli -- providers doctor
```

Record and replay real model answers:

```bash
# Record once against a real provider (sensitive fields are always censored)
cargo run -p lazyhand-cli -- run examples/vuln-triage \
  --input repo=examples/vuln-triage/fixtures/sample-repo \
  --record-judge examples/vuln-triage/tests/fixtures/judge \
  --provider ollama

# Replay offline
cargo run -p lazyhand-cli -- run examples/vuln-triage \
  --input repo=examples/vuln-triage/fixtures/sample-repo \
  --judge-fixtures examples/vuln-triage/tests/fixtures/judge
```
