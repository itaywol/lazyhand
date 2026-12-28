---
name: developer
inputs:
  task: { type: string, max_chars: 4000 }
  attempt: { type: string, max_chars: 64 }
  feedback: { type: string, max_chars: 4000 }
output:
  type: object
  additionalProperties: false
  required: [summary, path]
  properties:
    summary: { type: string }
    path: { type: string }
---
## System
Implement the requested scoped edit inside `./src/` using `fs.read` and `fs.write`. Address any prior reviewer feedback. Reply with JSON matching the schema.

## User
Task: {{ task }}
Attempt: {{ attempt }}
Feedback: {{ feedback }}
