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

```bash
curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh | sh
```

Prebuilt binaries are also on the [Releases](https://github.com/itaywol/lazyhand/releases) page (`install.ps1` on Windows). From source (Rust 1.91+ and a C compiler; Lua is vendored):

```bash
cargo install --path crates/lazyhand-cli
```

<details>
<summary>Installing a prerelease (beta)</summary>

Prereleases (such as `v0.1.0-beta.1`) are not served by `/releases/latest`; pass `LAZYHAND_VERSION`:

```bash
curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh | LAZYHAND_VERSION=v0.1.0-beta.1 sh
```

On Windows PowerShell:

```powershell
$env:LAZYHAND_VERSION = 'v0.1.0-beta.1'
irm https://raw.githubusercontent.com/itaywol/lazyhand/main/install.ps1 | iex
```

</details>

## Quickstart

```bash
lazyhand init my-workflows && cd my-workflows
lazyhand run "check git status"
```

`check`, `test`, and `harness promote` are in the [reference](docs/reference.md). `init` writes `[approvals] channel = "terminal"` and defaults to a local Ollama model (`gpt-oss:20b`). Use `lazyhand init --provider openai-compat` and set `OPENAI_API_KEY` for an OpenAI-compatible API.

More: [CLI and workspace reference](docs/reference.md) · [examples/vuln-triage](examples/vuln-triage) · [examples/ci-issue-triage](examples/ci-issue-triage) (a Lazyhand-evolved GitHub issue triage harness running in CI, returning label and close recommendations only)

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

See [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), and [SECURITY.md](SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
