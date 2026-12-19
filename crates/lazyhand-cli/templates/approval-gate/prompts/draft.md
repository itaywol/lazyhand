---
name: draft
inputs:
  task: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [content]
  properties:
    content: { type: string }
---
Draft the file contents for this task. Do not claim the file was written.
{{ task }}
