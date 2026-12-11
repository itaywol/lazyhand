# vuln-triage example

Hand-written Lazyhand harness that builds a Rust repository, runs `cargo audit --json`, judges each advisory with a typed `judge()` call (`prompts/triage-finding.md`), and asks for approval before writing a report outside `./work`.

## Commands (run from repository root)

```bash
# Static check (manifest, prompts, require() modules, Lua 5.5 syntax)
cargo run -p lazyhand-cli -- check examples/vuln-triage

# Run Lua unit tests with mocked shell, judge, and approvals
cargo run -p lazyhand-cli -- test examples/vuln-triage

# Dry-run with canned shell stubs + recorded judge fixtures + console trace
cargo run -p lazyhand-cli -- run examples/vuln-triage \
  --input repo=examples/vuln-triage/fixtures/sample-repo \
  --dry-run \
  --stubs examples/vuln-triage/tests/fixtures/stubs.yaml \
  --judge-fixtures examples/vuln-triage/tests/fixtures/judge \
  --approve deny \
  --trace console

# Live feedback while editing (re-checks on every save, never executes)
cargo run -p lazyhand-cli -- check examples/vuln-triage --watch

# Hot reload while editing (cancels and re-runs on every save)
cargo run -p lazyhand-cli -- run examples/vuln-triage \
  --input repo=examples/vuln-triage/fixtures/sample-repo \
  --dry-run \
  --stubs examples/vuln-triage/tests/fixtures/stubs.yaml \
  --judge-fixtures examples/vuln-triage/tests/fixtures/judge \
  --approve deny \
  --hot
```
