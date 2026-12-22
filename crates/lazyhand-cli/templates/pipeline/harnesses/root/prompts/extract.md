---
name: extract
inputs:
  text: { type: string, required: true, max_chars: 8000 }
output:
  type: object
  additionalProperties: false
  required: [title, items]
  properties:
    title: { type: string }
    items: { type: array, items: { type: string } }
---
Extract a short title and the key items from this text:
{{ text }}
