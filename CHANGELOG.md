# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0-beta.1] - Unreleased

### Added

- **Embedded Lua harness runtime (`lazyhand-runtime`, `lazyhand-testkit`):** Strict-mode Lua 5.5 (default) and Lua 5.4 (`--features lua54`) execution with capabilities (`fs`, `shell`, `http`, `prompt`, `judge`, `agent`, `mcp`, `drafts`, `introspect`, `harness.run`), `json.array()` for typed empty arrays, sandboxed `tests/*.test.lua` runner with mocked capabilities, watch/hot reload, and Lua error tracing.
- **Declarative harness format (`lazyhand-format`):** `manifest.yaml` schema and JSON Schema, `prompts/*.md` YAML front-matter validation with actionable hints, `overrides/*.yaml` grant overlays, `lazyhand.toml` workspace configuration, sectioned `spec` output, LuaLS editor typings (`lua/`), and static control-flow graph extraction for `harness.main` via tree-sitter Lua.
- **In-runtime agent loop and model providers (`lazyhand-providers`, `lazyhand-runtime`):** `agent.run` tool loop with generated system prompts, token/step/context/output budgets, model effort and usage reporting, redacted truncated turn excerpts on length stops, and providers for `ollama`, `openai-compat` (with provider-safe tool names), `systemone`, and `mock` (with recorded judge fixtures).
- **Policy, approvals, and secrets (`lazyhand-policy`, `lazyhand-secrets`):** Grant enforcement for filesystem paths, hosts, programs, providers, and secrets; run limits; manifest approval rules with interactive terminal and scripted approval channels; grant promotion; and secret redaction across logs and traces.
- **MCP integration (`lazyhand-mcp`):** MCP tool calls, lazy agent bridge, contract lockfile, and schema drift detection.
- **Telemetry and streaming events (`lazyhand-telemetry`):** OpenTelemetry tracing, local trace recording and inspection, and a versioned NDJSON workflow event stream.
- **CLI and starter root harness (`lazyhand-cli`):** `lazyhand` binary with `init`, `check`, `graph`, `run` (including positional task input and `--hot`), `test`, `trace`, `repl`, `providers`, `init-lsp`, `schema`, `grants`, `spec`, `harness`, and `mcp` subcommands; embedded starter root harness with intent routing, exploration, single-pass drafting into `_drafts/`, and bounded check/test/acceptance repair loops; prebuilt GitHub Release binaries and `install.sh` / `install.ps1` installers.
- **Examples and documentation:** Complete runnable vulnerability-triage harness (`examples/vuln-triage`), Lazyhand-evolved recommendation-only GitHub issue triage harness wired into CI (`examples/ci-issue-triage`), CLI and workspace reference (`docs/reference.md`), evolve evaluation notes (`docs/evolve-evaluation.md`), release documentation (`docs/releasing.md`), contributing guide (`CONTRIBUTING.md`), Code of Conduct (`CODE_OF_CONDUCT.md`), and security policy (`SECURITY.md`).
