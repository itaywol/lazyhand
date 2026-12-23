# Packaging

Release archives stay the source of truth: `lazyhand-<tag>-<target>.tar.gz` on Unix and `lazyhand-<tag>-x86_64-pc-windows-msvc.zip` on Windows. The release workflow also publishes `.deb` and `.rpm` packages built with [nFPM](https://nfpm.goreleaser.com/) from `packaging/nfpm.yaml`.

`scripts/install.sh`, `scripts/install.ps1`, the Homebrew tap, the GHCR image (`packaging/docker/Dockerfile`), and the Nix flake are unchanged.

## crates.io and cargo-binstall

`lazyhand-cli` carries `[package.metadata.binstall]` that points at those GitHub Release archives. Linux GNU hosts are redirected to the musl archives. After the crate is published:

```bash
cargo binstall lazyhand-cli
cargo install lazyhand-cli
```

Workspace crates pin path-dependency versions so `cargo package` / `cargo publish --dry-run` can run. `lazyhand-testkit` is `publish = false`.

## Ready-to-submit manifests

Templates in this directory use `@version@`, `@tag@`, and checksum placeholders. On each GitHub Release the workflow runs `packaging/render.py` and uploads `lazyhand-<tag>-packaging.tar.gz` with filled copies:

| Path | Target |
| --- | --- |
| `scoop/lazyhand.json` | Scoop |
| `aur/PKGBUILD` | AUR `lazyhand-bin` |
| `winget/` | `microsoft/winget-pkgs` (`itaywol.Lazyhand`) |
| `chocolatey/` | Chocolatey community package |
| `aqua/registry.yaml` | aqua registry; mise can consume the same aqua package |
| `llm-agents.nix/package.nix` | [`numtide/llm-agents.nix`](https://github.com/numtide/llm-agents.nix) |

Homebrew-core is intentionally omitted.

Render a local copy from a release `SHA256SUMS` file:

```bash
python3 packaging/render.py --version 0.3.0 --tag v0.3.0 --sums SHA256SUMS --out /tmp/lazyhand-packaging
```
