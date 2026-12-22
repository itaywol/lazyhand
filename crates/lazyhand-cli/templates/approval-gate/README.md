# Approval-gate workflow

Draft a file write, then rely on Lazyhand approvals before `fs.write` runs.

```bash
lazyhand check && lazyhand test
lazyhand run "write a short project note"
```
