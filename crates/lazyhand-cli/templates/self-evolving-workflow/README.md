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

Explicit authoring (`lazyhand evolve`) skips routing. The `scope` prompt suggests an approach, an alternative, relevant integrations and one important question. The workflow can ask to share a directory map (names only) or confirm up to two specific MCP reads before `brainstorm` proposes the plan. The `DISCOVERY_SCOPE` table in `workflow.lua` narrows server/tool pairs and names the required scope argument. No MCP tools are enabled by default. A lookup needs a configured HTTP server, an exact manifest tool, `mcp.call` permission and separate confirmation of the arguments. Use trusted read-only servers.

In the TUI, press `c` to comment on a plan line, `Ctrl-S` to keep the comment and `r` to send comments together. After feedback, choose **revise**, **explore**, **pause** or **cancel**. Continue a paused plan from the author's run history (`h`) or `lazyhand evolve --continue-plan <RUN_ID>` with the original project and `--from` source. This starts fresh with the proposal and feedback, not earlier approvals.

Accepting `input.plan` prompts for the destination workspace and confirms before any generation writes. Drafting writes the manifest and Lua, prompt batches, and tests directly into `_drafts/<name>/`, and reviews the complete file set, including any seed from an existing workflow. Role bindings apply to the generated workflow, not the authoring calls. Unfinished drafts stay on disk so you can edit or resume them (`--from <alias>/_drafts/<name>`). Promotion is separate. Check actual responses on representative inputs before relying on a draft.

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
