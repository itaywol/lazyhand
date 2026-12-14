# Releasing

Releases are Git tags. The first release is `v0.1.0`, matching `version` under `[workspace.package]` in `Cargo.toml`.

1. Bump that version to `X.Y.Z` and commit.
2. Tag the commit and push the tag:

```bash
git tag vX.Y.Z
git push origin vX.Y.Z
```

Pushing `vX.Y.Z` runs [`.github/workflows/release.yml`](../.github/workflows/release.yml). The tag must be exactly `v` plus the workspace version. The workflow builds `lazyhand` for Linux (musl), macOS, and Windows, attaches `lazyhand-<tag>-<target>.tar.gz` (`.zip` on Windows), `LICENSE`, `NOTICE`, `README.md`, and `SHA256SUMS`, and publishes a GitHub Release with generated notes.

`workflow_dispatch` on the same workflow builds those targets and uploads artifacts. It does not publish a release.

While the repository is private, release assets and `https://raw.githubusercontent.com/itaywol/lazyhand/main/install.sh` require authentication. They are anonymous once the repository is public. `install.sh` and `install.ps1` accept `GITHUB_TOKEN` and `LAZYHAND_VERSION` for that case.
