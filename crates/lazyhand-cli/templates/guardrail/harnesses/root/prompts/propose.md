---
name: propose
inputs:
  task: { type: string, required: true, max_chars: 8000 }
  previous: { type: string, max_chars: 4000, default: "" }
output:
  type: object
  additionalProperties: false
  required: [result]
  properties:
    result: { type: string }
---
Task:
{{ task }}

Previous proposal (empty on the first attempt):
{{ previous }}

Write a public answer. Do not include secrets, private paths, or unreleased details.
