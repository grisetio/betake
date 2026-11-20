from __future__ import annotations

import json
import os
import unittest
from pathlib import Path

CORE_FIXTURES = Path(__file__).resolve().parents[1] / "fixtures" / "core"
WRITE_VARIABLE = "BETAKE_WRITE_CORE_VECTORS"


def rendered(vectors: object) -> str:
    return json.dumps(vectors, indent=2) + "\n"


def assert_recorded(
    case: unittest.TestCase, name: str, module: str, vectors: object
) -> None:
    path = CORE_FIXTURES / name
    text = rendered(vectors)
    if os.environ.get(WRITE_VARIABLE) == "1":
        path.parent.mkdir(exist_ok=True)
        path.write_text(text, encoding="utf-8")
    recorded = path.read_text(encoding="utf-8") if path.exists() else ""
    case.assertEqual(
        text,
        recorded,
        f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
        f"unittest {module}",
    )
