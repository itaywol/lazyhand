<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: composable evolving agentic workflows" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

**Composable evolving agentic workflows.** Write them in Lua; run them under explicit permissions, limits, and approvals.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh | sh
```

Prebuilt binaries are also on the [Releases](https://github.com/itaywol/lazyhand/releases) page (`install.ps1` on Windows). From source (Rust 1.91+ and a C compiler; Lua is vendored):

```bash
cargo install --path crates/lazyhand-cli
```

## Quickstart

```bash
lazyhand init my-workflows && cd my-workflows
lazyhand run --approve terminal --input task="draft a harness that checks git status"
```

`check`, `test`, and `harness promote` are in the [reference](docs/reference.md). `init` defaults to a local Ollama model (`gpt-oss:20b`). Use `lazyhand init --provider openai-compat` and set `OPENAI_API_KEY` for an OpenAI-compatible API.

## How it works

- A harness is a folder: `manifest.yaml`, `harness.lua`, `prompts/`, `tests/`.
- Capabilities (shell, fs, http, MCP, sub-harnesses) are declared up front; anything beyond that needs approval at run time.
- `judge()` makes typed model calls; secrets are referenced by name; runs emit OpenTelemetry traces.
- The generated `root` harness drafts new harnesses into `_drafts/`; `harness promote` checks and tests a draft, shows its permissions diff, and moves it into the workspace.

More: [CLI and workspace reference](docs/reference.md) · [examples/vuln-triage](examples/vuln-triage)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
