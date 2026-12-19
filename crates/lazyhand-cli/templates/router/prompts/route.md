---
name: route
inputs:
  task: { type: string, required: true, max_chars: 4000 }
questions:
  route:
    type: choice
    instructions: Classify the task for a specialized handler.
    criteria:
      summarize: The user wants a short summary of the given text or topic.
      extract: The user wants structured fields pulled from the input.
      other: The task is neither a summary nor an extraction.
---
Task:
{{ task }}
