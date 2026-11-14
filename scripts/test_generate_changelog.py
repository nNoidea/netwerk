#!/usr/bin/env python3
"""Hermetic unit tests for scripts/generate_changelog.py."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import generate_changelog


def run_git(repo: Path, *args: str) -> str:
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "Example Maintainer",
        "GIT_AUTHOR_EMAIL": "maintainer@example.invalid",
        "GIT_COMMITTER_NAME": "Example Maintainer",
        "GIT_COMMITTER_EMAIL": "maintainer@example.invalid",
    }
    proc = subprocess.run(
        ["git", *args],
        cwd=repo,
        env=env,
        check=True,
        text=True,
        capture_output=True,
    )
    return proc.stdout.strip()


class TestGenerateChangelog(unittest.TestCase):
    def test_generate_changelog_lists_commit_messages_separated_by_hr(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            run_git(repo, "init")

            (repo / "README.md").write_text("init\n", encoding="utf-8")
            run_git(repo, "add", "README.md")
            run_git(repo, "commit", "-m", "initial release")
            run_git(repo, "tag", "v0.1.0")

            (repo / "README.md").write_text("one\n", encoding="utf-8")
            run_git(repo, "add", "README.md")
            run_git(repo, "commit", "-m", "did some ui stuff")

            (repo / "README.md").write_text("two\n", encoding="utf-8")
            run_git(repo, "add", "README.md")
            run_git(repo, "commit", "-m", "fix bug\n\nmore context on the second line")

            (repo / "README.md").write_text("three\n", encoding="utf-8")
            run_git(repo, "add", "README.md")
            run_git(repo, "commit", "-m", "final tweak")

            notes = generate_changelog.generate_changelog(
                prev_tag="v0.1.0",
                current_ref="HEAD",
                cwd=repo,
            )

            self.assertEqual(
                notes,
                "final tweak\n\n---\n\nfix bug\n\nmore context on the second line\n\n---\n\ndid some ui stuff\n",
            )
            self.assertNotIn("initial release", notes)

    def test_generate_changelog_initial_release_without_prev_tag(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            run_git(repo, "init")

            (repo / "Cargo.toml").write_text("[package]\nname='netwerk'\n", encoding="utf-8")
            run_git(repo, "add", "Cargo.toml")
            run_git(repo, "commit", "-m", "first Netwerk release")

            notes = generate_changelog.generate_changelog(
                prev_tag="",
                current_ref="HEAD",
                cwd=repo,
            )

            self.assertEqual(notes, "first Netwerk release\n")

    def test_generate_changelog_skips_merge_commits(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            run_git(repo, "init")
            run_git(repo, "checkout", "-b", "main")

            (repo / "a.txt").write_text("base\n", encoding="utf-8")
            run_git(repo, "add", "a.txt")
            run_git(repo, "commit", "-m", "base")
            run_git(repo, "tag", "v0.1.0")

            run_git(repo, "checkout", "-b", "topic")
            (repo / "b.txt").write_text("topic\n", encoding="utf-8")
            run_git(repo, "add", "b.txt")
            run_git(repo, "commit", "-m", "topic work")

            run_git(repo, "checkout", "main")
            (repo / "a.txt").write_text("main\n", encoding="utf-8")
            run_git(repo, "add", "a.txt")
            run_git(repo, "commit", "-m", "main work")
            run_git(repo, "merge", "--no-ff", "topic", "-m", "Merge branch 'topic'")

            notes = generate_changelog.generate_changelog(
                prev_tag="v0.1.0",
                current_ref="HEAD",
                cwd=repo,
            )

            self.assertNotIn("Merge branch", notes)
            self.assertIn("main work", notes)
            self.assertIn("topic work", notes)
            self.assertEqual(notes.count("\n\n---\n\n"), 1)

    def test_cli_accepts_workflow_args_and_handles_empty_range(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            run_git(repo, "init")
            (repo / "file.txt").write_text("v1\n", encoding="utf-8")
            run_git(repo, "add", "file.txt")
            run_git(repo, "commit", "-m", "baseline")
            run_git(repo, "tag", "v0.1.0")

            script = Path(__file__).resolve().parent / "generate_changelog.py"
            empty_proc = subprocess.run(
                ["python3", str(script), "v0.1.0", "HEAD", "v0.2.0"],
                cwd=repo,
                check=True,
                text=True,
                capture_output=True,
            )
            self.assertEqual(empty_proc.stdout, "No notable changes recorded.\n")

            (repo / "file.txt").write_text("v2\n", encoding="utf-8")
            run_git(repo, "add", "file.txt")
            run_git(repo, "commit", "-m", "cleanup")

            proc = subprocess.run(
                ["python3", str(script), "v0.1.0", "HEAD", "v0.2.0"],
                cwd=repo,
                check=True,
                text=True,
                capture_output=True,
            )
            self.assertEqual(proc.stdout, "cleanup\n")


if __name__ == "__main__":
    unittest.main()
