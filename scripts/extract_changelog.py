#!/usr/bin/env python3
"""Extract release notes for a specific version from CHANGELOG.md."""

from __future__ import annotations

import re
import sys
from pathlib import Path


def extract_version_notes(changelog_text: str, version: str) -> str:
    """Return the Markdown body for `version` (with or without leading `v`)."""
    normalized = version.strip().removeprefix("v")
    if not normalized:
        raise ValueError("Version argument must not be empty.")

    heading_re = re.compile(rf"^##\s+\[?v?{re.escape(normalized)}\]?(?:\s|$)")
    next_section_re = re.compile(r"^##\s+")

    lines = changelog_text.splitlines()
    start_idx: int | None = None
    for idx, line in enumerate(lines):
        if heading_re.match(line.strip()):
            start_idx = idx + 1
            break

    if start_idx is None:
        raise ValueError(f"Version `{normalized}` was not found in changelog.")

    body: list[str] = []
    for line in lines[start_idx:]:
        if next_section_re.match(line.strip()):
            break
        body.append(line.rstrip())

    while body and not body[0].strip():
        body.pop(0)
    while body and not body[-1].strip():
        body.pop()

    if not body:
        raise ValueError(f"Changelog section for version `{normalized}` is empty.")

    return "\n".join(body) + "\n"


def main(argv: list[str]) -> int:
    if len(argv) < 2 or not argv[1].strip():
        sys.stderr.write("usage: extract_changelog.py <version> [changelog_path]\n")
        return 1

    version = argv[1].strip()
    changelog_path = Path(argv[2]) if len(argv) > 2 and argv[2].strip() else Path("CHANGELOG.md")

    try:
        text = changelog_path.read_text(encoding="utf-8")
        notes = extract_version_notes(text, version)
    except (OSError, ValueError) as exc:
        sys.stderr.write(f"error: {exc}\n")
        return 1

    sys.stdout.write(notes)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
