# ci-issue-triage

Recommendation-only GitHub issue triage harness. Evolved by Lazyhand (`lazyhand root`
evolve) and promoted from `_drafts/ci-issue-triage`.

CI supplies untrusted issue text plus the repo’s existing label names. The harness
returns `{ close, labels, comment }` only — no GitHub, network, shell, or filesystem
actions. Lua validates label subset/dedup and rejects `wontfix` / `help wanted`.

## Commands (from repository root)

```bash
cargo run -p lazyhand-cli -- check examples/ci-issue-triage
cargo run -p lazyhand-cli -- test examples/ci-issue-triage

# Live run (needs OPENROUTER_API_KEY and a workspace lazyhand.toml with openai-compat)
cargo run -p lazyhand-cli -- run examples/ci-issue-triage --approve deny --input '{
  "issue_content": "Crash on startup…",
  "labels": ["bug", "harness", "documentation"]
}'
```

## GitHub Actions

`.github/workflows/issue-triage.yml` runs this harness on `issues` opened / edited /
reopened, then posts a recommendation comment. It does not apply labels or close the
issue. Requires repository secret `OPENROUTER_API_KEY`.
