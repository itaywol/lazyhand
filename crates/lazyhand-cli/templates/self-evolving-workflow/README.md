# Lazyhand Workspace

The project workflow lives under `workflows/<project>/`. It routes tasks to promoted workflows, explores new ones under narrow permissions, and drafts reusable workflows into `_drafts/<slug>/`.

## Quick start

```bash
# 1. Validate and test the project workflow offline
lazyhand check && lazyhand test

# 2. Run a task or draft a specialized workflow
lazyhand run "check git status"

# 3. Inspect the proposed files and try independent inputs before promotion
lazyhand workflow check _drafts/<name>
lazyhand test _drafts/<name>
lazyhand workflow promote <name>
lazyhand run <name>
```

## How drafts are reviewed

This workflow sets acceptance criteria before writing files. After static checks and mocked tests pass, a separate model call reviews the generated code, prompts and tests against the original contract and two examples. A failed review feeds the same bounded repair loop. Inspect `draft.acceptance` in the trace for the verdict and evidence.

Explicit authoring (`lazyhand evolve`) skips routing, keeps the original task, and revises an editable plan until it is accepted. Drafting then writes the manifest and Lua, prompt batches, and tests, and reviews the complete file set, including any seed from an existing workflow. Role bindings apply to the generated workflow, not to these authoring calls.

Planning and review use the configured model without tools. They do not run the generated workflow live or promote it. During `lazyhand evolve`, accepting `input.plan` prompts for the destination workspace and confirms before any generation writes, then writes directly into `_drafts/<name>/`. Unfinished drafts stay on disk so you can edit or resume them (`--from <alias>/_drafts/<name>`). Promotion is separate. Check actual responses on representative inputs before relying on a draft.

## Workspace layout

`lazyhand.toml` declares workspace members under `[workspace]`:

```toml
[workspace]
workflows = ["workflows/*"]
promote_to = "workflows"
```

- List registered workflows from anywhere in the workspace with `lazyhand workflow list`.
- Target any workflow by path (`lazyhand test workflows/<name>`), by member name (`lazyhand test <name>`), or omit the argument from the project folder when it has a single workflow, or while standing inside a workflow directory (or any subfolder of one).
- Prefer a flat layout? Set `workflows = ["*"]` (or explicit names like `["scraper"]`) and `promote_to = "."`. Existing projects that keep a workflow at `.` still work.

## Growing your workspace

- **Approvals & grants:** `[approvals] channel = "terminal"` asks in a terminal before elevating capabilities. Headless runs deny. `--approve` overrides the setting. Persist grants into `overrides/` or `manifest.yaml`.
- **Inspect runs:** Run `lazyhand trace last` or `lazyhand graph` to inspect execution and control flow.
- **MCP tools:** Uncomment `[mcp.<server>]` in `lazyhand.toml` and pin schemas with `lazyhand mcp lock`.
