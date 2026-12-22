---
name: verify
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  result: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [pass]
  properties:
    pass: { type: boolean }
---
Does this result meet the original goal?

Goal:
{{ task }}

Result:
{{ result }}
