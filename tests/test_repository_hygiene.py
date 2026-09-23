from __future__ import annotations

import subprocess
import unittest
from pathlib import Path

from tests.runtime_artifact_test_support import (
    RUNTIME_ARTIFACT_CANDIDATES,
    RUNTIME_ARTIFACT_PATTERNS,
    contains_runtime_artifact_signature,
    is_runtime_artifact,
)

PROJECT_ROOT = Path(__file__).resolve().parents[1]


class RepositoryHygieneTests(unittest.TestCase):
    def test_git_excludes_journal_runtime_artifacts(self) -> None:
        tracked = subprocess.run(
            ["git", "ls-files", "-z"],
            cwd=PROJECT_ROOT,
            check=True,
            capture_output=True,
        ).stdout.split(b"\x00")
        tracked_paths = tuple(Path(value.decode()) for value in tracked if value)

        artifact_paths = tuple(
            path for path in tracked_paths if is_runtime_artifact(path)
        )
        self.assertEqual((), artifact_paths)
        for path in tracked_paths:
            payload = (PROJECT_ROOT / path).read_bytes()
            with self.subTest(path=path):
                self.assertFalse(contains_runtime_artifact_signature(payload))

        ignore_patterns = {
            line
            for line in (PROJECT_ROOT / ".gitignore").read_text().splitlines()
            if line and not line.startswith("#")
        }
        self.assertLessEqual(set(RUNTIME_ARTIFACT_PATTERNS), ignore_patterns)

        ignored = subprocess.run(
            ["git", "check-ignore", "--stdin"],
            cwd=PROJECT_ROOT,
            input="\n".join(RUNTIME_ARTIFACT_CANDIDATES) + "\n",
            check=False,
            capture_output=True,
            text=True,
        )
        self.assertEqual(0, ignored.returncode)
        self.assertEqual(
            set(RUNTIME_ARTIFACT_CANDIDATES), set(ignored.stdout.splitlines())
        )


if __name__ == "__main__":
    unittest.main()
