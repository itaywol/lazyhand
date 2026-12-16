# Releasing

Releases are Git tags matching `v` plus `version` under `[workspace.package]` in `Cargo.toml` (for example `v0.1.0-beta.1` for a prerelease, or `v0.1.0` for a stable release).

1. Bump `version` in `Cargo.toml`, run `cargo update -w` to update `Cargo.lock`, and commit.
2. Tag the commit and push the tag:

```bash
git tag vX.Y.Z
git push origin vX.Y.Z
```

Pushing a `v*` tag runs [`.github/workflows/release.yml`](../.github/workflows/release.yml). The tag must be exactly `v` plus the workspace version. The workflow builds `lazyhand` for Linux (musl), macOS, and Windows, attaches `lazyhand-<tag>-<target>.tar.gz` (`.zip` on Windows), `LICENSE`, `NOTICE`, `README.md`, and `SHA256SUMS`, and publishes a GitHub Release with generated notes.

Tags containing a hyphen (such as `v0.1.0-beta.1`) are published as prereleases (`--prerelease --latest=false`), so `/releases/latest` skips them. Install a prerelease by setting `LAZYHAND_VERSION`:

```bash
curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh | LAZYHAND_VERSION=v0.1.0-beta.1 sh
```

On Windows PowerShell:

```powershell
$env:LAZYHAND_VERSION = 'v0.1.0-beta.1'
irm https://raw.githubusercontent.com/itaywol/lazyhand/main/install.ps1 | iex
```

`workflow_dispatch` on the same workflow builds those targets and uploads artifacts. It does not publish a release.

While the repository is private, release assets and `https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh` require authentication. They are anonymous once the repository is public. `install.sh` and `install.ps1` accept `GITHUB_TOKEN` and `LAZYHAND_VERSION` for that case.
