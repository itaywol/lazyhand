---
name: triage-finding
inputs:
  id:          { type: string, max_chars: 64 }
  package:     { type: string, max_chars: 128 }
  version:     { type: string, max_chars: 64 }
  title:       { type: string, max_chars: 300 }
  description: { type: string, max_chars: 4000 }
questions:
  needs_attention:
    type: noul
    instructions: >
      From this advisory alone, would a maintainer of an application that depends on
      this package need to act soon?
  severity:
    type: choice
    instructions: How severe is this advisory?
    criteria:
      low: Minor impact, hard to exploit, or limited to unusual configurations.
      medium: Real impact but needs specific conditions.
      high: Serious impact with broad or easy exploitation.
---
Advisory {{ id }} concerns the Rust package {{ package }}, version {{ version }}.

Title: {{ title }}

Description:
{{ description }}
