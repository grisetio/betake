from __future__ import annotations

import fnmatch
import subprocess
import unittest
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parents[1]
RUNTIME_ARTIFACT_PATTERNS = (
    "*.db",
    "*.sqlite",
    "*.sqlite3",
    "*-wal",
    "*-shm",
    "*-journal",
)
SQLITE_MAGIC = b"SQLite format 3\x00"
WAL_MAGICS = (b"\x37\x7f\x06\x82", b"\x37\x7f\x06\x83")
ROLLBACK_JOURNAL_MAGIC = b"\xd9\xd5\x05\xf9\x20\xa1\x63\xd7"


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
            path
            for path in tracked_paths
            if any(
                fnmatch.fnmatch(path.name, pattern)
                for pattern in RUNTIME_ARTIFACT_PATTERNS
            )
        )
        self.assertEqual((), artifact_paths)
        for path in tracked_paths:
            payload = (PROJECT_ROOT / path).read_bytes()
            with self.subTest(path=path):
                self.assertNotIn(SQLITE_MAGIC, payload)
                self.assertFalse(payload.startswith(WAL_MAGICS))
                self.assertFalse(payload.startswith(ROLLBACK_JOURNAL_MAGIC))

        candidates = (
            "runtime.db",
            "runtime.sqlite",
            "runtime.sqlite3",
            "runtime.sqlite3-wal",
            "runtime.sqlite3-shm",
            "runtime.sqlite3-journal",
        )
        ignored = subprocess.run(
            ["git", "check-ignore", "--stdin"],
            cwd=PROJECT_ROOT,
            input="\n".join(candidates) + "\n",
            check=False,
            capture_output=True,
            text=True,
        )
        self.assertEqual(0, ignored.returncode)
        self.assertEqual(set(candidates), set(ignored.stdout.splitlines()))


if __name__ == "__main__":
    unittest.main()
