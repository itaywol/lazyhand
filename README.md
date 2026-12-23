<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: Agentic workflows that get shit done" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

Agents hallucinating on you? Tired of managing context and grinding your teeth keeping their schedules and work sharp?

**Lazyhand puts you in control.** Workflows with agents as steps inside them, composable, locked down with explicit permissions and grants, and built for workflows that draft workflows.

<p align="center">
  <img alt="Lazyhand demo" src="https://github.com/user-attachments/assets/81d0fbd2-b15c-4d85-9389-b35b5716eb37" width="100%">
</p>

## Install

macOS and Linux:

```bash
curl -fsSL https://lazyhand.ai/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://lazyhand.ai/install.ps1 | iex
```

Homebrew: `brew install itaywol/tap/lazyhand`

Docker: `docker run --rm -it ghcr.io/itaywol/lazyhand --help`

Nix: `nix run https://github.com/itaywol/lazyhand/archive/main.tar.gz`, prebuilt via [lazyhand.cachix.org](https://lazyhand.cachix.org) (see [docs/guides/nix.mdx](docs/guides/nix.mdx))

Debian/Ubuntu: install the `.deb` from [GitHub Releases](https://github.com/itaywol/lazyhand/releases). Fedora/RHEL: install the matching `.rpm`.

`cargo binstall lazyhand-cli` and `cargo install lazyhand-cli` use the published crate. Release binaries and `cargo install` include every command. Optional Cargo features for a smaller build are in the [installation docs](docs/installation.mdx). Scoop, AUR, WinGet, Chocolatey, aqua/mise, and llm-agents.nix manifests are in [packaging/](packaging/README.md).

## Quickstart

```bash
lazyhand init
lazyhand new my-workflows
cd my-workflows
lazyhand run "check git status"
```

`lazyhand tui` browses the workspace. Commands, flags, and keyboard shortcuts are in the [CLI reference](docs/reference/cli.mdx) and the [TUI guide](docs/guides/tui.mdx).

More: [examples](examples)

## FYI

<details>
<summary>Why Lazyhand?</summary>

Well i worked with chats, i worked with bots in chats, i worked with terminal harnesses. Eventually any work has structure and agents should play into work and not work re-imagined by agents.
This project allows me to define work, break it down, let the soft work that is usually hard to describe in program get offloaded to agents and the output streamed back into workflow.

</details>

<details>
<summary>Why does the glove have four fingers?</summary>

Because five looked too cringy in the illustrations.

</details>

<details>
<summary>Why gloves?</summary>

Lazy hand. It came naturally, and a glove was the most aesthetic way to draw the mascot and logo.

</details>

## Roadmap

See [the roadmap](.github/ROADMAP.md).

## Contributing

See [CONTRIBUTING.md](.github/CONTRIBUTING.md), [CODE_OF_CONDUCT.md](.github/CODE_OF_CONDUCT.md), and [SECURITY.md](.github/SECURITY.md). Licensed under [Apache-2.0](LICENSE); attribution is in [NOTICE](NOTICE).
