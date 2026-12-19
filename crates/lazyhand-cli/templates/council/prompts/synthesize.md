---
name: synthesize
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  skeptic: { type: string, required: true, max_chars: 4000 }
  pragmatist: { type: string, required: true, max_chars: 4000 }
  specialist: { type: string, required: true, max_chars: 4000 }
output:
  type: object
  additionalProperties: false
  required: [verdict, rationale]
  properties:
    verdict: { type: string }
    rationale: { type: string }
---
Synthesize one verdict from the council. Break ties explicitly.

Question:
{{ task }}

skeptic:
{{ skeptic }}

pragmatist:
{{ pragmatist }}

specialist:
{{ specialist }}
