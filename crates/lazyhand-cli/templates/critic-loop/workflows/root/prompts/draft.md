---
name: draft
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  critique: { type: string, max_chars: 2000, default: "" }
output:
  type: object
  additionalProperties: false
  required: [result]
  properties:
    result: { type: string }
---
Task:
{{ task }}

Previous critique (empty on the first attempt):
{{ critique }}

Write the answer. If a critique is present, revise the previous attempt.
