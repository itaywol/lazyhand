# ci-issue-triage

GitHub issue triage harness. Evolved by Lazyhand (`lazyhand root` evolve) and promoted
from `_drafts/ci-issue-triage`.

CI supplies untrusted issue text, repository label names, and open issues (`{number, title}`).
The harness declares `grants: []` — no shell, filesystem, HTTP, MCP, or judge capabilities
beyond the single `agent.run` model call. It returns
`{ close, close_reason, duplicate_of, labels, comment }`, and Lua enforces:

- `labels` is a deduplicated subset of supplied labels and rejects `wontfix`, `help wanted`, and `security`.
- `close = true` is allowed only when `close_reason` is `duplicate` (`duplicate_of` must be in `open_issues`; adds `duplicate`) or `spam` (adds `invalid`).
- Security-related issues are never closed and receive no public `security` label (the reply redirects to the repository's private security advisories page).

## Commands (from repository root)

```bash
cargo run -p lazyhand-cli -- check examples/ci-issue-triage
cargo run -p lazyhand-cli -- test examples/ci-issue-triage

# Live run (needs OPENROUTER_API_KEY; `lazyhand init --provider openrouter` writes the user config)
cargo run -p lazyhand-cli -- run examples/ci-issue-triage --approve deny --input '{
  "issue_content": "Crash on startup…",
  "labels": ["bug", "harness", "documentation", "duplicate", "invalid", "needs-info"],
  "open_issues": [{"number": 12, "title": "Startup crash on macOS"}]
}'
```

## GitHub Actions

`.github/workflows/issue-triage.yml` triggers on `issues` (`opened`, `reopened`, and `edited`
only when `title` or `body` changed) and splits work across two jobs with workflow-level
`permissions: {}`:

1. `recommend` (`contents: read`, `issues: read`, holds `OPENROUTER_API_KEY`): installs
   the newest published `lazyhand` binary with `./install.sh` (`GITHUB_TOKEN` is
   `github.token`; `LAZYHAND_VERSION` is unset), runs this harness with `--trace`, prints
   stdout/stderr and a trace/token summary to the job log, validates the output JSON, and
   uploads it as an artifact. The run uses `--output json`, so the published binary must
   provide that flag.
2. `apply` (`issues: write`, `contents: read`, no `OPENROUTER_API_KEY`, no repo checkout):
   downloads and re-validates the recommendation, ensures area labels exist (`harness`,
   `infrastructure`, `TokenOps`, `integrations`, `evals`, `needs-info`, `needs-decision`),
   adds valid labels (add-only), closes clear duplicates or spam as `not planned` (never
   security-related issues), and updates its `<!-- lazyhand-triage -->` comment in place
   after neutralizing `@`-mentions, stripping unapproved links, and capping comment length.

Requires repository secret `OPENROUTER_API_KEY`.
