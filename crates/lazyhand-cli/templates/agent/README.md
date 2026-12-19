# Agent harness

The root harness runs one `agent.run` on `task`. It may read files under `./`. Approvals ask in a terminal before those reads.

```bash
lazyhand check && lazyhand test
lazyhand run "summarize README.md"
```
