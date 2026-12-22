---
name: summarize
inputs:
  task: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [result]
  properties:
    result: { type: string }
---
Summarize the task in a few sentences:
{{ task }}
