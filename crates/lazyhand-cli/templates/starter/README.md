# Lazyhand Workspace

The root harness lives right here at `.` next to `lazyhand.toml`. It routes tasks to promoted harnesses, explores new ones under narrow permissions, and drafts reusable workflows into `_drafts/<slug>/` using `.` as the base template.

## Quick start

```bash
# 1. Validate and test the root harness offline
lazyhand check && lazyhand test

# 2. Run a task or draft a specialized harness
lazyhand run "check git status"

# 3. Verify, promote, and run the promoted harness by name
lazyhand harness check <name>
lazyhand harness promote <name>
lazyhand run <name>
```

## Workspace layout

`lazyhand.toml` declares workspace members under `[workspace]`:

```toml
[workspace]
harnesses = [".", "harnesses/*"]
promote_to = "harnesses"
```

- List registered harnesses from anywhere in the workspace with `lazyhand harness list`.
- Target any harness by path (`lazyhand test harnesses/<name>`), by member name (`lazyhand test <name>`), or omit the argument while standing inside a harness directory (or any subfolder of one).
- Prefer a flat layout? Set `harnesses = [".", "*"]` (or explicit names like `[".", "scraper"]`) and `promote_to = "."`.

## Growing your workspace

- **Approvals & grants:** `[approvals] channel = "terminal"` asks in a terminal before elevating capabilities. Headless runs deny. `--approve` overrides the setting. Persist grants into `overrides/` or `manifest.yaml`.
- **Inspect runs:** Run `lazyhand trace last` or `lazyhand graph` to inspect execution and control flow.
- **MCP tools:** Uncomment `[mcp.<server>]` in `lazyhand.toml` and pin schemas with `lazyhand mcp lock`.
