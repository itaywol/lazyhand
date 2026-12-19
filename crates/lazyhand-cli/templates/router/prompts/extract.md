---
name: extract
inputs:
  task: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [result]
  properties:
    result: { type: string }
---
Extract the key fields from the task as compact text:
{{ task }}
