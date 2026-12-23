# Releasing

Releases are automated with [`release-please`](https://github.com/googleapis/release-please) via [`.github/workflows/release.yml`](../.github/workflows/release.yml), configured by [`.github/release-please-config.json`](../.github/release-please-config.json) and [`.github/.release-please-manifest.json`](../.github/.release-please-manifest.json).

## Release flow

1. Merge PRs into `main` with Conventional Commit titles (enforced by [`.github/workflows/pr-title.yml`](../.github/workflows/pr-title.yml)).
2. On every push to `main`, the `release-please` job opens or updates a release PR that bumps `[workspace.package].version` in `Cargo.toml`, updates the workspace entries in `Cargo.lock`, updates `.github/.release-please-manifest.json`, and updates `CHANGELOG.md`.
3. **Merging the release PR cuts the release.** Review the proposed version and changelog, then merge the PR to confirm.
4. Merging pushes the release commit to `main`, triggering `release.yml` again:
   - `release-please` creates the `vX.Y.Z` (or `vX.Y.Z-beta.N`) Git tag and GitHub Release.
   - In the same workflow run, the build matrix compiles `lazyhand` for Linux (musl x86_64/aarch64), macOS (Intel/Apple Silicon), and Windows (x86_64), verifies the tag matches `v` plus `[workspace.package].version` in `Cargo.toml`, writes `SHA256SUMS`, and uploads all archives and `SHA256SUMS` to that GitHub Release (`gh release upload --clobber`).
   - Linux builds also attach `.deb` and `.rpm` packages produced with nFPM (`packaging/nfpm.yaml`). The publish job renders Scoop, AUR, WinGet, Chocolatey, aqua/mise, and `llm-agents.nix` manifests from `packaging/` and uploads `lazyhand-<tag>-packaging.tar.gz`.
   - After publish, the `docker` job builds `packaging/docker/Dockerfile` and pushes a multi-arch image to `ghcr.io/itaywol/lazyhand` tagged with the version, the `v`-prefixed tag, and `latest` on non-prerelease tags.
   - After publish, the `homebrew` job updates `lazyhand.rb` in [`itaywol/homebrew-tap`](https://github.com/itaywol/homebrew-tap) on non-prerelease tags when `HOMEBREW_TAP_GITHUB_TOKEN` is set.

`lazyhand-cli` includes cargo-binstall metadata for the GitHub Release archives. Workspace crates pin path-dependency versions for `cargo package`. See [packaging/README.md](../packaging/README.md).

## Prereleases

The workspace starts in beta prerelease mode (`"versioning": "prerelease"`, `"prerelease": true`, `"prerelease-type": "beta"`, `"make-latest": false`, `"initial-version": "0.1.0-beta.1"`):

- The first release PR proposes `0.1.0-beta.1`, followed by `0.1.0-beta.2`, `0.1.0-beta.3`, and so on.
- Hyphenated tags are marked as GitHub prereleases (`--prerelease --latest=false`), so `/releases/latest` skips them.

`scripts/install.sh` and `scripts/install.ps1` try `/releases/latest` first. When that returns 404 or no tag, they take the first non-draft release from `/releases?per_page=30` (newest first) that has an archive for the current target, and print `No stable release yet; installing prerelease <tag>`.

Pin a tag with `LAZYHAND_VERSION` (with or without a leading `v`):

```bash
curl -fsSL https://raw.githubusercontent.com/itaywol/lazyhand/main/scripts/install.sh | LAZYHAND_VERSION=v0.1.0-beta.1 sh
```

On Windows PowerShell:

```powershell
$env:LAZYHAND_VERSION = 'v0.1.0-beta.1'
irm https://raw.githubusercontent.com/itaywol/lazyhand/main/scripts/install.ps1 | iex
```

## Cutting stable `0.1.0`

When ready to graduate from `0.1.0-beta.N` to stable `0.1.0`:

1. Update [`.github/release-please-config.json`](../.github/release-please-config.json): set `"prerelease": false` and `"make-latest": true` (or remove `"make-latest"`), and merge that PR into `main`.
2. On the next push to `main`, `release-please` updates the release PR to propose `0.1.0` (dropping `-beta.N`).
3. Review and merge that release PR to tag `v0.1.0`, mark it as the latest release, and upload the release binaries.

Once `v0.1.0` is published, switch `"versioning"` to `"default"` if you no longer need prerelease numbering.

## Manual rebuild of an existing tag

Trigger [`.github/workflows/release.yml`](../.github/workflows/release.yml) via `workflow_dispatch` with the existing `tag` (for example `v0.1.0-beta.1`). The workflow checks out that tag, rebuilds all 5 targets, verifies `tag == v<Cargo.toml version>`, regenerates `SHA256SUMS`, and re-uploads assets to that existing GitHub Release with `--clobber`.

Release assets and `https://raw.githubusercontent.com/itaywol/lazyhand/main/scripts/install.sh` are anonymous when the repository is public. Set `GITHUB_TOKEN` when installing from a private repo or to avoid GitHub API rate limits. `scripts/install.sh` and `scripts/install.ps1` accept `GITHUB_TOKEN` (it is never printed) and `LAZYHAND_VERSION`. With a token, a failed browser download URL falls back to the release asset API (`Accept: application/octet-stream` on the asset `url`).
