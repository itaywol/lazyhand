# Judge harness

The root harness grades `candidate` against `criteria` with a tool-free `agent.run`. It returns a `verdict`, a `score`, and a short `rationale`.

```bash
lazyhand check && lazyhand test
lazyhand run --input candidate="The patch adds a regression test." --input criteria="Accept only changes that include a test."
```
