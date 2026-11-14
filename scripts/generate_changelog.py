#!/usr/bin/env python3
"""Generate simple Markdown release notes by listing commit messages."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path


def get_commit_messages(
    prev_tag: str = "",
    current_ref: str = "HEAD",
    cwd: Path | None = None,
) -> list[str]:
    """Return non-merge commit messages between `prev_tag` and `current_ref`."""
    rev_range = f"{prev_tag}..{current_ref}" if prev_tag else current_ref
    try:
        proc = subprocess.run(
            ["git", "log", "--no-merges", "-z", "--pretty=format:%B", rev_range],
            cwd=cwd,
            check=True,
            text=True,
            capture_output=True,
        )
    except (subprocess.CalledProcessError, FileNotFoundError):
        return []

    messages: list[str] = []
    for raw in proc.stdout.split("\x00"):
        message = raw.strip()
        if not message or message.startswith("Merge "):
            continue
        messages.append(message)
    return messages


def generate_changelog(
    prev_tag: str = "",
    current_ref: str = "HEAD",
    cwd: Path | None = None,
) -> str:
    """Join commit messages with Markdown horizontal rules (`---`)."""
    messages = get_commit_messages(prev_tag=prev_tag, current_ref=current_ref, cwd=cwd)
    if not messages:
        return "No notable changes recorded.\n"
    return "\n\n---\n\n".join(messages) + "\n"


def main(argv: list[str]) -> int:
    prev_tag = argv[1].strip() if len(argv) > 1 else ""
    current_ref = argv[2].strip() if len(argv) > 2 and argv[2].strip() else "HEAD"

    sys.stdout.write(
        generate_changelog(
            prev_tag=prev_tag,
            current_ref=current_ref,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
