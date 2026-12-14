<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: composable evolving agentic workflows" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

**Composable evolving agentic workflows.** Explore a new task with a model, then reuse that harness on a smaller or local one: deterministic Lua steps, and direct `mcp.call` without a model.

## Install

Requires Rust 1.91+ and a C compiler (Lua is vendored and built from source).

```bash
git clone https://github.com/itaywol/lazyhand && cd lazyhand
cargo install --path crates/lazyhand-cli
```

## Quickstart

```bash
lazyhand init my-ws && cd my-ws && lazyhand check && lazyhand test   # scaffold the root harness, validate, test offline
lazyhand run --approve terminal --input task="draft a harness that checks git status"
lazyhand harness promote <name>                                       # review the draft in _drafts/, then promote it
lazyhand run <name>
```

`init` defaults to a local Ollama model (`gpt-oss:20b`). Use `lazyhand init --provider openai-compat` and set `OPENAI_API_KEY` for an OpenAI-compatible API. Run `lazyhand --help` for every command.

## How it works

- `root` routes a known task with `judge` and `harness.run`. A new task goes through `agent.run` under a narrowed `allow`; `introspect.run` captures the run, and `evolve` writes `_drafts/<slug>/` via `drafts.write`. `harness promote` checks, tests, and moves it into the workspace.
- Run that harness by name. Direct `mcp.call` does not call a model, so the rerun need not use a frontier model. Each provider in `lazyhand.toml` sets a `model`; `judge()` and `agent.run` take `provider`.
- Breaking `mcp.drift` sends `root` back to explore, which can draft again. Capabilities are scoped; pass `--approve` when one is not granted.

More: [CLI and workspace reference](docs/reference.md) · [examples/vuln-triage](examples/vuln-triage)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
