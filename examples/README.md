# Examples

- [ci-issue-triage](ci-issue-triage) — Lazyhand-evolved GitHub issue triage harness that runs in CI and returns label and close recommendations only.

## Templates

[`templates`](templates) is a relative symlink to the built-in `lazyhand new` project templates in [`crates/lazyhand-cli/templates`](../crates/lazyhand-cli/templates). Scaffold one with `lazyhand new my-workflows --template <name>`.

- [self-evolving-workflow](../crates/lazyhand-cli/templates/self-evolving-workflow) — default; routes, explores, and drafts harnesses
- [agent](../crates/lazyhand-cli/templates/agent) — one `agent.run` with an `fs.read` grant
- [judge](../crates/lazyhand-cli/templates/judge) — grades a candidate against criteria
- [router](../crates/lazyhand-cli/templates/router) — classifies a task and dispatches in Lua
- [pipeline](../crates/lazyhand-cli/templates/pipeline) — extracts, validates, and writes a record
- [approval-gate](../crates/lazyhand-cli/templates/approval-gate) — drafts a write and waits for approval
- [map-reduce](../crates/lazyhand-cli/templates/map-reduce) — summarizes files, then synthesizes a report
- [diff-watch](../crates/lazyhand-cli/templates/diff-watch) — calls a model only when state changed
- [critic-loop](../crates/lazyhand-cli/templates/critic-loop) — drafts, critiques, and retries
- [plan-execute-verify](../crates/lazyhand-cli/templates/plan-execute-verify) — plans, executes, and verifies
- [best-of-n](../crates/lazyhand-cli/templates/best-of-n) — compares candidates and picks a winner
- [council](../crates/lazyhand-cli/templates/council) — gathers three views and synthesizes a verdict
- [guardrail](../crates/lazyhand-cli/templates/guardrail) — proposes an answer and checks it against policy
- [bare](../crates/lazyhand-cli/templates/bare) — minimal harness
