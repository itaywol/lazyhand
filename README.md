<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banners/readme-banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banners/readme-banner-light.png">
    <img alt="Lazyhand: Agentic workflows that get shit done" src="assets/brand/banners/readme-banner-light.png" width="720">
  </picture>
</p>

**Agentic workflows that get shit done.**

A harness that writes itself.

Usual agents rethink every job on a frontier model and burn tokens doing it again. Lazyhand is **workflow driven** and **self evolving**: it figures a job out once, then reruns it on a small or local model, or with no model at all. You write the harness that powers your work, with no black box and no harness voodoo: settled steps run as plain code, the **agentic** part steps in only where a choice is still open, and the **customizable** workflow stays fully under your control. **Permissions & grants** set what it may do, and **deep traceability** is what powers the next evolution.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/loop/loop-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/loop/loop-light.png">
    <img alt="The Lazyhand mascot drawing smaller copies of itself" src="assets/brand/loop/loop-light.png" width="720">
  </picture>
</p>

## Install

macOS and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/itaywol/lazyhand/main/install.ps1 | iex
```

Verify:

```bash
lazyhand --version
```

The installer picks the newest release (the newest prerelease when no stable release exists), checks SHA256 against `SHA256SUMS`, and installs to `~/.local/bin` (`%USERPROFILE%\.local\bin` on Windows). `LAZYHAND_VERSION=<tag>` pins a tag, with or without a leading `v`. Set `GITHUB_TOKEN` when installing from a private repo or to avoid GitHub API rate limits.

<details>
<summary>Other ways to install</summary>

### Download a release archive

Published archives and `SHA256SUMS` are on the [Releases](https://github.com/itaywol/lazyhand/releases) page.

```bash
tag=<tag> # replace with a tag from Releases
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64|Linux-amd64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64|Linux-arm64) target=aarch64-unknown-linux-musl ;;
  Darwin-arm64|Darwin-aarch64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  *) echo "unsupported target" >&2; exit 1 ;;
esac
asset="lazyhand-${tag}-${target}.tar.gz"
base="https://github.com/itaywol/lazyhand/releases/download/${tag}"
curl -fsSL -o "$asset" "${base}/${asset}"
curl -fsSL -o SHA256SUMS "${base}/SHA256SUMS"
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum -c --ignore-missing SHA256SUMS
else
  expected=$(awk -v f="$asset" '$2 == f { print $1; exit }' SHA256SUMS)
  actual=$(shasum -a 256 "$asset" | awk '{ print $1 }')
  test "$expected" = "$actual"
fi
mkdir -p "$HOME/.local/bin"
tar -xzf "$asset"
install -m 755 lazyhand "$HOME/.local/bin/lazyhand"
```

Windows archives are named `lazyhand-<tag>-x86_64-pc-windows-msvc.zip` in the same release. Set `GITHUB_TOKEN` when installing from a private repo or to avoid GitHub API rate limits; `install.sh` and `install.ps1` send it for you.

### Build from source

Rust 1.91+ and a C compiler. Lua is vendored.

```bash
git clone https://github.com/itaywol/lazyhand && cd lazyhand
cargo install --path crates/lazyhand-cli
```

### GitHub Actions

```yaml
- name: Install lazyhand
  env:
    GITHUB_TOKEN: ${{ github.token }} # set when the repository is private, or to avoid GitHub API rate limits
  run: curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh | sh
```

`github.token` needs `contents: read` when the repository is private. From a checkout of this repo, `sh ./install.sh` is the same installer. See [examples/ci-issue-triage](examples/ci-issue-triage).

</details>

## Quickstart

```bash
lazyhand init
lazyhand new my-workflows
cd my-workflows
lazyhand run "check git status"
```

Run `lazyhand tui` to browse the workspace, follow a live workflow, review drafts, or replay a run. On a terminal, `lazyhand run` without inputs opens the form for the current harness. Use `--no-tui` to run directly. See [interactive workspace and keyboard shortcuts](docs/reference.md#interactive-workspace).

`init` configures a provider on this machine (OpenAI, OpenRouter, Ollama, or a custom OpenAI-compatible URL), stores an API key in the OS keychain or an owner-only credentials file, and checks that provider. On a TTY it can then install shell completions and editor schemas; both questions default to no. `new` scaffolds a project from that default. The default template is `self-evolving-workflow`. Other `--template` values include `agent`, `judge`, `router`, `pipeline`, `approval-gate`, `map-reduce`, `diff-watch`, `critic-loop`, `plan-execute-verify`, `best-of-n`, `council`, `guardrail`, and `bare`. If you run `lazyhand` in a directory that is not a workspace or harness yet, it prints those next steps. `lazyhand completions` and `lazyhand setup` install the same shell, editor, and schema support later. `check`, `test`, and `harness promote` are in the [reference](docs/reference.md).

More: [CLI and workspace reference](docs/reference.md) · [examples/ci-issue-triage](examples/ci-issue-triage) (a Lazyhand-evolved GitHub issue triage harness running in CI, returning label and close recommendations only)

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
