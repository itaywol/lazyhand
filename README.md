<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: Agentic workflows that get shit done" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

<p align="center">
  <strong>Agentic workflows that get shit done.</strong><br>
  <a href="https://lazyhand.ai">lazyhand.ai</a>
  ·
  <a href="https://docs.lazyhand.ai">docs.lazyhand.ai</a>
</p>

**Lazyhand puts you in control.** Define the work, drop agents in as steps, and keep every capability behind explicit grants.

- Settled work stays in Lua. The model is called only where a choice is still open.
- Workflows can draft the next workflow, then you review and promote.
- A TUI, CLI, and daemon so you can run, inspect, and lock the work down.

<p align="center">
  <img alt="Lazyhand demo" src="https://github.com/user-attachments/assets/81d0fbd2-b15c-4d85-9389-b35b5716eb37" width="100%">
</p>

## Install

```bash
curl -fsSL https://lazyhand.ai/install.sh | sh
brew install itaywol/tap/lazyhand
nix run https://github.com/itaywol/lazyhand/archive/main.tar.gz
cargo binstall lazyhand-cli
```

Full options: [docs.lazyhand.ai/installation](https://docs.lazyhand.ai/installation)

## Read the docs

**[docs.lazyhand.ai](https://docs.lazyhand.ai)**

Contributing: [CONTRIBUTING.md](.github/CONTRIBUTING.md) · License: [Apache-2.0](LICENSE)
