---
name: route
inputs:
  task:    { type: string, max_chars: 4000 }
  harness: { type: string, max_chars: 128 }
  summary: { type: string, max_chars: 4000 }
questions:
  matches:
    type: noul
    instructions: Should this task be delegated to this specialized harness?
    criteria:
      "yes": The harness clearly covers this task's domain and workflow.
      "no": The task is unrelated, broader, or asks to draft a new harness.
---
Task:
{{ task }}

Candidate harness: {{ harness }}
Static workflow summary:
{{ summary }}
