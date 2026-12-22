# Lazyhand Workspace

The project harness lives under `harnesses/<project>/`. It routes tasks to promoted harnesses, explores new ones under narrow permissions, and drafts reusable workflows into `_drafts/<slug>/`.

## Quick start

```bash
# 1. Validate and test the project harness offline
lazyhand check && lazyhand test

# 2. Run a task or draft a specialized harness
lazyhand run "check git status"

# 3. Inspect the proposed files and try independent inputs before promotion
lazyhand harness check _drafts/<name>
lazyhand test _drafts/<name>
lazyhand harness promote <name>
lazyhand run <name>
```

## How drafts are reviewed

This workflow sets acceptance criteria before writing files. After static checks and mocked tests pass, a separate model call reviews the generated code, prompts and tests against the original contract and two examples. A failed review feeds the same bounded repair loop. Inspect `draft.acceptance` in the trace for the verdict and evidence.

Planning and review use the configured model without tools. They do not run the generated workflow live or promote it. Check actual responses on representative inputs before relying on a draft.

## Workspace layout

`lazyhand.toml` declares workspace members under `[workspace]`:

```toml
[workspace]
harnesses = ["harnesses/*"]
promote_to = "harnesses"
```

- List registered harnesses from anywhere in the workspace with `lazyhand harness list`.
- Target any harness by path (`lazyhand test harnesses/<name>`), by member name (`lazyhand test <name>`), or omit the argument from the project folder when it has a single harness, or while standing inside a harness directory (or any subfolder of one).
- Prefer a flat layout? Set `harnesses = ["*"]` (or explicit names like `["scraper"]`) and `promote_to = "."`. Existing projects that keep a harness at `.` still work.

## Growing your workspace

- **Approvals & grants:** `[approvals] channel = "terminal"` asks in a terminal before elevating capabilities. Headless runs deny. `--approve` overrides the setting. Persist grants into `overrides/` or `manifest.yaml`.
- **Inspect runs:** Run `lazyhand trace last` or `lazyhand graph` to inspect execution and control flow.
- **MCP tools:** Uncomment `[mcp.<server>]` in `lazyhand.toml` and pin schemas with `lazyhand mcp lock`.
