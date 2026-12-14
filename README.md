<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: composable evolving agentic workflows" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

**Composable evolving agentic workflows.**

A harness that writes itself.

- **Workflow driven.** A known job runs on the workflow that fits, and a new job is drafted as one.
- **Self evolving.** The harness drafts the next workflow from a job it has already done.
- **Agentic.** A model can work a new job and use tools to finish it.
- **Customizable.** A workflow is a folder you can read, change, test, and reuse.
- **Permissions and grants.** A workflow can only do what you grant, unless you approve more.
- **Deep traceability.** Runs are traced, and the harness learns from those traces as it evolves.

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
