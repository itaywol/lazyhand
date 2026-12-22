---
name: synthesize
inputs:
  notes: { type: array, required: true }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Synthesize one report from these notes:
{{ notes }}
