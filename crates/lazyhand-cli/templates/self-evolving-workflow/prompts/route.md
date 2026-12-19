---
name: route
inputs:
  task:    { type: string, max_chars: 4000 }
  harness: { type: string, max_chars: 128, default: "none" }
  summary: { type: string, max_chars: 4000, default: "{}" }
questions:
  intent:
    type: choice
    instructions: Is the user asking to create or update a reusable workflow/harness, or to run or investigate a task now?
    criteria:
      build: The user asks to build, create, draft, define, scaffold, or update a reusable workflow, automation, or harness.
      run: The user wants to execute an existing workflow or investigate/perform a task right now.
  matches:
    type: noul
    instructions: Should this task be delegated to this specialized harness?
    criteria:
      "yes": Candidate harness is not "none", intent is run, and the harness clearly covers this task's domain and workflow.
      "no": Candidate harness is "none", intent is build, or the task is unrelated or broader.
---
Task:
{{ task }}

Candidate harness: {{ harness }}
Static workflow summary:
{{ summary }}
