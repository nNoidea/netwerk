#!/usr/bin/env python3
"""Hermetic unit tests for scripts/extract_changelog.py."""

import subprocess
import tempfile
import unittest
from pathlib import Path

import extract_changelog


SAMPLE_CHANGELOG = """# Changelog

All notable changes to Netwerk are documented here.

## [0.1.1] - 2026-12-06

### Changed
- Open on Ethernet tab whenever wired Ethernet is connected.

### Fixed
- Clean up Cargo dependencies and sync Cargo.lock on local install.

## [0.1.0] - 2026-11-14

- Initial Flatpak release.
"""


class TestExtractChangelog(unittest.TestCase):
    def test_extracts_top_and_bottom_sections_preserving_formatting(self) -> None:
        notes_011 = extract_changelog.extract_version_notes(SAMPLE_CHANGELOG, "0.1.1")
        self.assertEqual(
            notes_011,
            "### Changed\n"
            "- Open on Ethernet tab whenever wired Ethernet is connected.\n"
            "\n"
            "### Fixed\n"
            "- Clean up Cargo dependencies and sync Cargo.lock on local install.\n",
        )

        notes_010 = extract_changelog.extract_version_notes(SAMPLE_CHANGELOG, "0.1.0")
        self.assertEqual(notes_010, "- Initial Flatpak release.\n")

    def test_supports_heading_variants_and_v_prefix_and_avoids_prefix_collision(self) -> None:
        changelog = (
            "# Changelog\n\n"
            "## [0.1.10]\n\n"
            "- Newer release.\n\n"
            "## v0.1.2\n\n"
            "- Prefixed heading.\n\n"
            "## 0.1.1\n\n"
            "- Bare heading.\n"
        )
        self.assertEqual(
            extract_changelog.extract_version_notes(changelog, "v0.1.1"),
            "- Bare heading.\n",
        )
        self.assertEqual(
            extract_changelog.extract_version_notes(changelog, "0.1.2"),
            "- Prefixed heading.\n",
        )
        with self.assertRaises(ValueError):
            extract_changelog.extract_version_notes(changelog, "0.1.1x")
        with self.assertRaises(ValueError):
            extract_changelog.extract_version_notes("## [0.1.10]\n\n- Only 0.1.10.\n", "0.1.1")

    def test_rejects_missing_or_empty_section(self) -> None:
        with self.assertRaises(ValueError):
            extract_changelog.extract_version_notes(SAMPLE_CHANGELOG, "9.9.9")

        empty_section = "# Changelog\n\n## [0.2.0]\n\n## [0.1.0]\n\n- Init.\n"
        with self.assertRaises(ValueError):
            extract_changelog.extract_version_notes(empty_section, "0.2.0")

    def test_cli_outputs_notes_and_reports_errors(self) -> None:
        script = Path(__file__).resolve().parent / "extract_changelog.py"
        with tempfile.TemporaryDirectory() as tmp:
            changelog_path = Path(tmp) / "CHANGELOG.md"
            changelog_path.write_text(SAMPLE_CHANGELOG, encoding="utf-8")

            ok_proc = subprocess.run(
                ["python3", str(script), "v0.1.0", str(changelog_path)],
                check=True,
                text=True,
                capture_output=True,
            )
            self.assertEqual(ok_proc.stdout, "- Initial Flatpak release.\n")

            err_proc = subprocess.run(
                ["python3", str(script), "0.9.9", str(changelog_path)],
                check=False,
                text=True,
                capture_output=True,
            )
            self.assertNotEqual(err_proc.returncode, 0)
            self.assertIn("0.9.9", err_proc.stderr)


if __name__ == "__main__":
    unittest.main()
