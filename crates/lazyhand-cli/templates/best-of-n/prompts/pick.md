---
name: pick
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  concise: { type: string, required: true, max_chars: 4000 }
  concrete: { type: string, required: true, max_chars: 4000 }
output:
  type: object
  additionalProperties: false
  required: [winner, rationale]
  properties:
    winner: { type: string, enum: [concise, concrete] }
    rationale: { type: string }
---
Pick the better candidate for this task and give a short rationale.

Task:
{{ task }}

concise:
{{ concise }}

concrete:
{{ concrete }}
