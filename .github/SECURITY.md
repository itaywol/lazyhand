# Security Policy

## Reporting a vulnerability

Please do not open a public issue for security problems.

Report privately through GitHub: [Report a vulnerability](https://github.com/itaywol/lazyhand/security/advisories/new) (Security tab → "Report a vulnerability").

Include the affected version or commit, a minimal reproduction, and the impact. You will get an acknowledgement as soon as the maintainer can; please allow time for a fix before public disclosure.

## Supported versions

Lazyhand is pre-1.0. Only the latest `main` is supported.

## Scope

Of particular interest: escapes from the permission, approval, or resource-limit model; secret leakage into traces or logs; and unsafe handling of workflow or MCP input.
