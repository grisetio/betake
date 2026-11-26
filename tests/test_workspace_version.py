from __future__ import annotations

import tomllib
import unittest
from pathlib import Path
from typing import Any

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]


def table(name: str) -> dict[str, Any]:
    return tomllib.loads((REPOSITORY_ROOT / name).read_text(encoding="utf-8"))


class WorkspaceVersionTests(unittest.TestCase):
    def test_the_rust_workspace_and_the_python_project_carry_one_version(
        self,
    ) -> None:
        self.assertEqual(
            table("Cargo.toml")["workspace"]["package"]["version"],
            table("pyproject.toml")["project"]["version"],
        )


if __name__ == "__main__":
    unittest.main()
