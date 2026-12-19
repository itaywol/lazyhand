---
name: summarize
inputs:
  path: { type: string, required: true, max_chars: 400 }
  text: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [summary]
  properties:
    summary: { type: string }
---
Summarize {{ path }}:
{{ text }}
