from __future__ import annotations

import ast
import unittest
from pathlib import Path
from typing import Final

BOUNDARY: Final = Path(__file__).resolve().parent
FORBIDDEN: Final = "betake"
ALLOWED: Final = {Path("boundary/adapter_client.py"): frozenset({"betake.adapter"})}


def imported_modules(tree: ast.AST) -> list[str]:
    modules: list[str] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            modules.extend(alias.name for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
            modules.append(node.module)
        elif (
            isinstance(node, ast.Call)
            and isinstance(node.func, (ast.Name, ast.Attribute))
            and (node.func.id if isinstance(node.func, ast.Name) else node.func.attr)
            in {"__import__", "import_module"}
            and node.args
            and isinstance(node.args[0], ast.Constant)
            and isinstance(node.args[0].value, str)
        ):
            modules.append(node.args[0].value)
    return modules


class IsolationTests(unittest.TestCase):
    def test_no_boundary_module_imports_betake(self) -> None:
        offenders = [
            f"{relative} imports {module}"
            for path in sorted(BOUNDARY.rglob("*.py"))
            for relative in [path.relative_to(BOUNDARY.parent)]
            for module in imported_modules(ast.parse(path.read_text(encoding="utf-8")))
            if module.split(".", 1)[0] == FORBIDDEN
            and module not in ALLOWED.get(relative, frozenset())
        ]
        self.assertEqual(
            [],
            offenders,
            "boundary cases judge any betake binary, so they must not import betake; "
            "only the adapter client uses the adapter codec",
        )


if __name__ == "__main__":
    unittest.main()
