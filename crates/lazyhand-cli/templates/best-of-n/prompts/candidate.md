---
name: candidate
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  style: { type: string, required: true, max_chars: 40 }
output:
  type: object
  additionalProperties: false
  required: [result]
  properties:
    result: { type: string }
---
Task:
{{ task }}

Write one candidate answer in a {{ style }} style.
