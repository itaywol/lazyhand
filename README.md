<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: composable evolving agentic workflows" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

**Composable evolving agentic workflows.**

A harness that writes itself.

Usual agents rethink every job on a frontier model and burn tokens doing it again. Lazyhand is **workflow driven** and **self evolving**: it figures a job out once, then reruns it on a small or local model (**Ollama** included), or with no model at all. The first pass is **agentic**, and the workflow it saves is **customizable** **Lua** in a **workspace**, checked with **tests**, shaped as **drafts**, and able to call **MCP** tools without a model. **Permissions & grants**, **limits**, and named **secrets** keep each run in bounds, and **deep traceability** is what powers the next evolution.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/svg/loop-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/svg/loop-light.svg">
    <img alt="Explore, draft, promote, then rerun" src="assets/brand/svg/loop-light.svg" width="720">
  </picture>
</p>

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

More: [CLI and workspace reference](docs/reference.md) · [examples/vuln-triage](examples/vuln-triage)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
