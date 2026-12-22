# Pipeline workflow

Extract structured fields, validate them in Lua, retry on failure, then write the result.

```bash
lazyhand check && lazyhand test
lazyhand run --input text="Ada Lovelace wrote notes on the Analytical Engine."
```
