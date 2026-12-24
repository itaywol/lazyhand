---
name: brainstorm
inputs:
  task: { type: string, max_chars: 8000 }
  spec: { type: string, max_chars: 16000 }
  workspace: { type: string, max_chars: 8000 }
  providers: { type: string, max_chars: 4000 }
  mcp: { type: string, max_chars: 4000 }
output:
  type: object
  additionalProperties: false
  required: [title, summary, content]
  properties:
    title: { type: string }
    summary: { type: string }
    content: { type: string }
---
## System
Draft a structured workflow plan before any files are written. Use only the capabilities, providers, MCP servers, and workspace inventory supplied in the inputs. Do not invent integrations that are not listed. Return a title, a one-line summary, and markdown content with goal, inputs, steps, grants, and open questions.

## User
Task:
{{ task }}

Capabilities:
{{ spec }}

Workspace:
{{ workspace }}

Providers:
{{ providers }}

MCP:
{{ mcp }}
