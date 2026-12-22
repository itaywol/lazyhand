---
name: summarize
inputs:
  previous: { type: string, required: true, max_chars: 8000 }
  current: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Previous state:
{{ previous }}

Current state:
{{ current }}

Summarize what changed.
