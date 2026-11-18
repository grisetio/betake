from __future__ import annotations

import ast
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
RECORD_KEEPING_MODULES = (
    "journal.py",
    "usage.py",
    "capture_store.py",
    "diagnostics.py",
    "_journal_failure.py",
)
NETWORK_MODULES = frozenset(
    {
        "socket",
        "ssl",
        "http",
        "urllib.request",
        "urllib3",
        "httpx",
        "requests",
        "smtplib",
    }
)


def imported_modules(path: Path) -> set[str]:
    modules: set[str] = set()
    for node in ast.walk(ast.parse(path.read_text())):
        if isinstance(node, ast.Import):
            modules.update(alias.name for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.module is not None:
            modules.add(node.module)
            modules.update(f"{node.module}.{alias.name}" for alias in node.names)
    return modules


def is_network_module(module: str) -> bool:
    return any(
        module == network or module.startswith(f"{network}.")
        for network in NETWORK_MODULES
    )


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

    def test_record_keeping_modules_import_no_network_client(self) -> None:
        for name in RECORD_KEEPING_MODULES:
            with self.subTest(module=name):
                imported = imported_modules(PROJECT_ROOT / "src" / "betake" / name)
                self.assertEqual([], sorted(filter(is_network_module, imported)), name)


if __name__ == "__main__":
    unittest.main()
