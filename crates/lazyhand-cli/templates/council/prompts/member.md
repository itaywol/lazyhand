---
name: member
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  role: { type: string, required: true, max_chars: 40 }
output:
  type: object
  additionalProperties: false
  required: [answer]
  properties:
    answer: { type: string }
---
You are the {{ role }} on a review council. Answer independently.

Question:
{{ task }}
