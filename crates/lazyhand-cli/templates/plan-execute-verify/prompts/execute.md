---
name: execute
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  plan: { type: string, required: true, max_chars: 4000 }
output:
  type: object
  additionalProperties: false
  required: [result]
  properties:
    result: { type: string }
---
Goal:
{{ task }}

Plan:
{{ plan }}

Carry out the plan and return the result.
