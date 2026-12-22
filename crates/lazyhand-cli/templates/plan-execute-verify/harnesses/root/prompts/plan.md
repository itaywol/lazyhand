---
name: plan
inputs:
  task: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [plan]
  properties:
    plan: { type: string }
---
Write a short plan for this goal:
{{ task }}
