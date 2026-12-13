# Lazyhand Workspace

This workspace starts with a single harness, `harnesses/root`, that routes tasks to promoted harnesses, explores new ones under narrow permissions, and drafts reusable workflows into `_drafts/<slug>/` using itself as the base template.

## Quick start

```bash
# 1. Enter the starter harness, check, and test offline
cd harnesses/root
lazyhand check && lazyhand test

# 2. Run a task or draft a specialized harness
lazyhand run --approve terminal --input task="draft a harness that checks git status"

# 3. Verify and promote a draft into harnesses/ (works anywhere in the workspace)
lazyhand harness check <slug>
lazyhand harness promote <slug>
```

## Growing your workspace

- **Approvals & grants:** Run with `--approve terminal` to elevate capabilities on demand and persist grants into `overrides/` or `manifest.yaml`.
- **Inspect runs:** Run `lazyhand trace last` or `lazyhand graph` inside a harness directory to inspect execution and control flow.
- **MCP tools:** Uncomment `[mcp.<server>]` in `lazyhand.toml` and pin schemas with `lazyhand mcp lock` inside the harness directory.
