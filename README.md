<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: composable evolving agentic workflows" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

**Composable evolving agentic workflows.** Write them in Lua; run them under explicit permissions, limits, and approvals.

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

- A harness is a folder: `manifest.yaml`, `harness.lua`, `prompts/`, `tests/`.
- Capabilities (shell, fs, http, MCP, sub-harnesses) are declared up front; anything beyond that needs approval at run time.
- `judge()` makes typed model calls; secrets are referenced by name; runs emit OpenTelemetry traces.
- The generated `root` harness drafts new harnesses into `_drafts/`; `harness promote` checks and tests a draft, shows its permissions diff, and moves it into the workspace.

More: [CLI and workspace reference](docs/reference.md) · [examples/vuln-triage](examples/vuln-triage)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
