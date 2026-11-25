from __future__ import annotations

import ast
import unittest
from pathlib import Path
from typing import Final

from boundary.test_isolation import FORBIDDEN, imported_modules

REPOSITORY: Final = Path(__file__).resolve().parents[1]
ENGINE: Final = REPOSITORY / "engine"


class EngineIsolationTests(unittest.TestCase):
    def test_no_engine_module_imports_betake(self) -> None:
        modules = sorted(ENGINE.rglob("*.py"))
        offenders = [
            f"{path.relative_to(REPOSITORY)} imports {module}"
            for path in modules
            for module in imported_modules(ast.parse(path.read_text(encoding="utf-8")))
            if module.split(".", 1)[0] == FORBIDDEN
        ]

        self.assertTrue(modules)
        self.assertEqual(
            [],
            offenders,
            "the engine tools outlive the Python package, so they must not import it",
        )


if __name__ == "__main__":
    unittest.main()
