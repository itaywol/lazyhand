#!/usr/bin/env python3
"""Fill packaging templates with a release version and SHA256SUMS."""

from __future__ import annotations

import argparse
import base64
import hashlib
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parent
TEMPLATES = [
    Path("scoop/lazyhand.json"),
    Path("aur/PKGBUILD"),
    Path("winget/itaywol.Lazyhand.yaml"),
    Path("winget/itaywol.Lazyhand.locale.en-US.yaml"),
    Path("winget/itaywol.Lazyhand.installer.yaml"),
    Path("chocolatey/lazyhand.nuspec"),
    Path("chocolatey/tools/chocolateyinstall.ps1"),
    Path("aqua/registry.yaml"),
    Path("llm-agents.nix/package.nix"),
]


def parse_sums(path: Path) -> dict[str, str]:
    sums: dict[str, str] = {}
    for line in path.read_text().splitlines():
        if not line.strip():
            continue
        digest, name = line.split(None, 1)
        sums[name.lstrip("*")] = digest.lower()
    return sums


def sri(hex_digest: str) -> str:
    raw = bytes.fromhex(hex_digest)
    return "sha256-" + base64.b64encode(raw).decode("ascii")


def replacements(version: str, tag: str, sums: dict[str, str]) -> dict[str, str]:
    def require(name: str) -> str:
        try:
            return sums[name]
        except KeyError as exc:
            raise SystemExit(f"SHA256SUMS is missing {name}") from exc

    windows = require(f"lazyhand-{tag}-x86_64-pc-windows-msvc.zip")
    linux_amd64 = require(f"lazyhand-{tag}-x86_64-unknown-linux-musl.tar.gz")
    linux_arm64 = require(f"lazyhand-{tag}-aarch64-unknown-linux-musl.tar.gz")
    darwin_amd64 = require(f"lazyhand-{tag}-x86_64-apple-darwin.tar.gz")
    darwin_arm64 = require(f"lazyhand-{tag}-aarch64-apple-darwin.tar.gz")
    return {
        "@version@": version,
        "@tag@": tag,
        "@sha_windows@": windows,
        "@sha_windows_upper@": windows.upper(),
        "@sha_linux_amd64@": linux_amd64,
        "@sha_linux_arm64@": linux_arm64,
        "@sha_darwin_amd64@": darwin_amd64,
        "@sha_darwin_arm64@": darwin_arm64,
        "@sri_linux_amd64@": sri(linux_amd64),
        "@sri_linux_arm64@": sri(linux_arm64),
        "@sri_darwin_amd64@": sri(darwin_amd64),
        "@sri_darwin_arm64@": sri(darwin_arm64),
    }


def render(version: str, tag: str, sums_path: Path, out_dir: Path) -> None:
    mapping = replacements(version, tag, parse_sums(sums_path))
    if out_dir.exists():
        shutil.rmtree(out_dir)
    for relative in TEMPLATES:
        source = ROOT / relative
        text = source.read_text()
        for key, value in mapping.items():
            text = text.replace(key, value)
        leftover = [token for token in mapping if token in text]
        if leftover:
            raise SystemExit(f"{relative} still contains {leftover}")
        if "@" in text and any(part.startswith("@") for part in text.split()):
            unused = sorted({part for part in text.replace('"', " ").split() if part.startswith("@") and part.endswith("@")})
            if unused:
                raise SystemExit(f"{relative} has unreplaced placeholders: {unused}")
        dest = out_dir / relative
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(text)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--sums", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    if args.tag != f"v{args.version}":
        raise SystemExit(f"tag {args.tag} does not match version {args.version}")
    render(args.version, args.tag, args.sums, args.out)


if __name__ == "__main__":
    main()
