#!/usr/bin/env python3
"""Check that docs/docs.json is valid JSON and matches docs/**/*.mdx."""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
DOCS_JSON = DOCS / "docs.json"


def normalize_slug(value: str) -> str | None:
    slug = value.strip()
    if not slug or "://" in slug or slug.startswith("#"):
        return None
    slug = slug.lstrip("/")
    if slug.endswith(".mdx"):
        slug = slug[: -len(".mdx")]
    return slug or None


def collect_slugs(node: object, slugs: set[str]) -> None:
    if isinstance(node, dict):
        root = node.get("root")
        if isinstance(root, str):
            slug = normalize_slug(root)
            if slug:
                slugs.add(slug)
        pages = node.get("pages")
        if isinstance(pages, list):
            for item in pages:
                if isinstance(item, str):
                    slug = normalize_slug(item)
                    if slug:
                        slugs.add(slug)
                else:
                    collect_slugs(item, slugs)
        for key, value in node.items():
            if key in {"pages", "root"}:
                continue
            collect_slugs(value, slugs)
    elif isinstance(node, list):
        for item in node:
            collect_slugs(item, slugs)


def mdx_slug(path: Path) -> str:
    return path.relative_to(DOCS).with_suffix("").as_posix()


def main() -> int:
    errors: list[str] = []
    try:
        data = json.loads(DOCS_JSON.read_text(encoding="utf-8"))
    except FileNotFoundError:
        print(f"{DOCS_JSON.relative_to(ROOT)}: file not found", file=sys.stderr)
        return 1
    except json.JSONDecodeError as exc:
        print(f"{DOCS_JSON.relative_to(ROOT)}: invalid JSON ({exc})", file=sys.stderr)
        return 1

    if not isinstance(data, dict):
        print(f"{DOCS_JSON.relative_to(ROOT)}: expected a JSON object", file=sys.stderr)
        return 1

    navigation = data.get("navigation")
    if navigation is None:
        errors.append("docs/docs.json: missing navigation")
        listed: set[str] = set()
    else:
        listed = set()
        collect_slugs(navigation, listed)

    on_disk = {mdx_slug(path) for path in DOCS.rglob("*.mdx")}

    for slug in sorted(listed):
        page = DOCS / f"{slug}.mdx"
        if not page.is_file():
            errors.append(f"docs/docs.json lists '{slug}' but {page.relative_to(ROOT)} is missing")

    for slug in sorted(on_disk - listed):
        errors.append(f"{(DOCS / f'{slug}.mdx').relative_to(ROOT)} is not registered in docs/docs.json")

    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
