---
name: reviewer
inputs:
  task: { type: string, max_chars: 4000 }
  path: { type: string, max_chars: 256 }
  attempt: { type: string, max_chars: 64 }
output:
  type: object
  additionalProperties: false
  required: [approved, issues, summary]
  properties:
    approved: { type: boolean }
    issues:
      type: array
      items: { type: string }
    summary: { type: string }
---
## System
Independently review the edited file using `fs.read`. Approve only when the change satisfies the task without unrelated modifications. Reply with JSON matching the schema.

## User
Task: {{ task }}
Edited path: {{ path }}
Attempt: {{ attempt }}
