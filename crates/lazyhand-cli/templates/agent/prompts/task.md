---
name: task
inputs:
  task: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [result]
  properties:
    result: { type: string }
---
## System
Complete the task using only the tools granted to this run.
Read, list, or check files only when the task needs them. Never invent file contents.
Return a concise result.

## User
{{ task }}
