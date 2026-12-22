# Agent workflow

This workflow runs one `agent.run` on `task`. It may read files under `./`. Approvals ask in a terminal before those reads.

```bash
lazyhand check && lazyhand test
lazyhand run "summarize the task"
```
