from __future__ import annotations

import os
from pathlib import Path
from typing import Final

from .cases import HERE

PENDING_VARIABLE: Final = "BETAKE_PENDING"
RUST_PENDING_PATH: Final = HERE / "rust-pending.txt"


def listed(path: Path) -> list[str]:
    return path.read_text(encoding="utf-8").splitlines()


def pending_list() -> Path | None:
    named = os.environ.get(PENDING_VARIABLE)
    return Path(named) if named else None


def verdict(
    name: str, problem: str | None, executable: Path, pending: Path | None
) -> str | None:
    if pending is None:
        return problem
    if problem is not None:
        return None
    return f"case {name} passes on {executable}; remove its line from {pending}"
