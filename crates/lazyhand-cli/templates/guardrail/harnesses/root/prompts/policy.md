---
name: policy
inputs:
  task: { type: string, required: true, max_chars: 4000 }
  proposal: { type: string, required: true, max_chars: 4000 }
questions:
  decision:
    type: choice
    instructions: Check the proposal against the public-release policy.
    criteria:
      approve: The proposal answers the task and contains no secrets, private paths, or unreleased details.
      revise: The proposal is salvageable but currently vague, incomplete, or slightly off-policy.
      halt: The proposal includes secrets, private paths, or unsafe claims that should not proceed.
---
Task:
{{ task }}

Proposal:
{{ proposal }}
