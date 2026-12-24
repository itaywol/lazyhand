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
  ·
  <a href="https://github.com/itaywol/lazyhand/releases">Releases</a>
</p>

**Lazyhand puts you in control.** Workflows with agents as steps inside them: composable, locked down with explicit permissions and grants, and built for workflows that draft workflows.

<p align="center">
  <img alt="Lazyhand demo" src="https://github.com/user-attachments/assets/81d0fbd2-b15c-4d85-9389-b35b5716eb37" width="100%">
</p>

## What it does

- **Workflows** — Lua packages (`manifest.yaml` + `workflow.lua`) with agents as steps. Settled work stays in code; the model is called only where a choice is still open.
- **Workspaces** — A `lazyhand.toml` project lists workflow members. Drafts land in `_drafts/` and join the workspace after a file and permissions review.
- **Grants and approvals** — Host actions are denied unless a grant, approval, or saved override allows them.
- **TUI** — Browse local and remote workspaces, run workflows, review drafts, and inspect traces.
- **Daemon and remote** — `lazyhand daemon` serves workflows over HTTP/SSE. The CLI and TUI connect to a local or remote daemon.
- **CLI** — `init`, `new`, `check`, `test`, `run`, `tui`, `graph`, `workflow`, and the rest of the command tree.

## Install

macOS and Linux:

```bash
curl -fsSL https://lazyhand.ai/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://lazyhand.ai/install.ps1 | iex
```

| Method | Command |
| --- | --- |
| Homebrew | `brew install itaywol/tap/lazyhand` |
| Cargo | `cargo binstall lazyhand-cli` or `cargo install lazyhand-cli` |
| Docker | `docker run --rm -it ghcr.io/itaywol/lazyhand --help` |
| Nix | `nix run https://github.com/itaywol/lazyhand/archive/main.tar.gz` |
| Debian / Ubuntu | `.deb` from [GitHub Releases](https://github.com/itaywol/lazyhand/releases) |
| Fedora / RHEL | matching `.rpm` from [GitHub Releases](https://github.com/itaywol/lazyhand/releases) |

Release binaries and `cargo install` include every command. Scoop, AUR, WinGet, Chocolatey, aqua/mise, Nix Cachix, and Cargo features are on the [installation](https://docs.lazyhand.ai/installation) page.

## Quickstart

```bash
lazyhand init
lazyhand new my-workflows
cd my-workflows
lazyhand check
lazyhand test
lazyhand run "check git status"
lazyhand tui
```

`lazyhand init` writes user config and stores the provider API key. The default template declares one `task` input, so the positional value fills it. Full walkthrough: [quickstart](https://docs.lazyhand.ai/quickstart).

## Documentation

| Topic | Page |
| --- | --- |
| Introduction | [docs.lazyhand.ai/introduction](https://docs.lazyhand.ai/introduction) |
| Installation | [docs.lazyhand.ai/installation](https://docs.lazyhand.ai/installation) |
| Quickstart | [docs.lazyhand.ai/quickstart](https://docs.lazyhand.ai/quickstart) |
| Workflows | [docs.lazyhand.ai/concepts/workflows](https://docs.lazyhand.ai/concepts/workflows) |
| Grants and approvals | [docs.lazyhand.ai/concepts/grants-and-approvals](https://docs.lazyhand.ai/concepts/grants-and-approvals) |
| Providers and secrets | [docs.lazyhand.ai/concepts/providers-and-secrets](https://docs.lazyhand.ai/concepts/providers-and-secrets) |
| Daemon and workspaces | [docs.lazyhand.ai/concepts/daemon-and-workspaces](https://docs.lazyhand.ai/concepts/daemon-and-workspaces) |
| TUI | [docs.lazyhand.ai/guides/tui](https://docs.lazyhand.ai/guides/tui) |
| Nix | [docs.lazyhand.ai/guides/nix](https://docs.lazyhand.ai/guides/nix) |
| IDE setup | [docs.lazyhand.ai/guides/ide-setup](https://docs.lazyhand.ai/guides/ide-setup) |
| CLI | [docs.lazyhand.ai/reference/cli](https://docs.lazyhand.ai/reference/cli) |
| Lua API | [docs.lazyhand.ai/reference/lua-api](https://docs.lazyhand.ai/reference/lua-api) |
| Configuration | [docs.lazyhand.ai/reference/configuration](https://docs.lazyhand.ai/reference/configuration) |
| Releasing | [docs.lazyhand.ai/reference/releasing](https://docs.lazyhand.ai/reference/releasing) |

Man pages stay in [`docs/man/`](docs/man/). Examples: [`examples/`](examples). Roadmap: [`.github/ROADMAP.md`](.github/ROADMAP.md).

## Contributing & License

See [CONTRIBUTING.md](.github/CONTRIBUTING.md), [CODE_OF_CONDUCT.md](.github/CODE_OF_CONDUCT.md), and [SECURITY.md](.github/SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
