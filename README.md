<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: Agentic workflows that get shit done" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

A harness that writes itself.

Usual agents rethink every job on a frontier model and burn tokens doing it again. Lazyhand is **workflow driven** and **self evolving**: it figures a job out once, then reruns it on a small or local model, or with no model at all. You write the harness that powers your work, with no black box and no harness voodoo: settled steps run as plain code, the **agentic** part steps in only where a choice is still open, and the **customizable** workflow stays fully under your control. **Permissions & grants** set what it may do, and **deep traceability** is what powers the next evolution.

## Install

macOS and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/itaywol/lazyhand/main/install.ps1 | iex
```

## Quickstart

```bash
lazyhand init
lazyhand new my-workflows
cd my-workflows
lazyhand run "check git status"
```

`lazyhand tui` browses the workspace. Commands, flags, and keyboard shortcuts are in the [reference](docs/reference.md).

More: [examples](examples)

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
