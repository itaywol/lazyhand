<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: composable evolving agentic workflows" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

**Composable evolving agentic workflows.**

A harness that writes itself.

Usual agents rethink every job on a frontier model and burn tokens doing it again. Lazyhand is **workflow driven** and **self evolving**: it figures a job out once, then reruns it on a small or local model, or with no model at all. You write the harness that powers your work, with no black box and no harness voodoo: settled steps run as plain code, the **agentic** part steps in only where a choice is still open, and the **customizable** workflow stays fully under your control. **Permissions & grants** set what it may do, and **deep traceability** is what powers the next evolution.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/loop/loop-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/loop/loop-light.png">
    <img alt="Explore, draft, promote, then rerun" src="assets/brand/loop/loop-light.png" width="720">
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

## FYI

<details>
<summary>Why does the glove have four fingers?</summary>

Because five looked too cringy in the illustrations.
</details>

<details>
<summary>Why gloves?</summary>

Lazy hand. It came naturally, and a glove was the most aesthetic way to draw the mascot and logo.
</details>

<details>
<summary>Why Lazyhand?</summary>

We work with agents and we write harnesses, and both are always processes. So why not combine the two into something that grows with you and stays under your control.
</details>

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
