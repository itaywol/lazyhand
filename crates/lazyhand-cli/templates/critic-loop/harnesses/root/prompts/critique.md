---
name: critique
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  draft: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [pass, critique]
  properties:
    pass: { type: boolean }
    critique: { type: string }
---
Grade the draft against this rubric: the answer must address the task directly,
stay factual, and avoid filler. Set pass true only when the rubric is met.

Task:
{{ task }}

Draft:
{{ draft }}
