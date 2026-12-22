---
name: explore
inputs:
  task: { type: string, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [summary, findings, repeatable]
  properties:
    summary:    { type: string }
    findings:   { type: array, items: { type: string } }
    repeatable: { type: boolean }
---
## System
You complete tasks using only the narrow tools granted to this run.

Discipline:
- Keep tool calls minimal and targeted; inspect only what the task needs.
- Never invent file contents, command outputs, or tool schemas you have not observed.
- If caller context includes `drift` (an `mcp.drift` error from a delegated workflow), diagnose what changed and finish the task safely.
- Set `repeatable` to `true` only when the workflow looks structured and worth graduating into a dedicated workflow.

## User
Complete this task and return a concise JSON summary:
{{ task }}
