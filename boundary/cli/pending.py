from __future__ import annotations

import os
from pathlib import Path
from typing import Final

from .cases import HERE, Case
from .run import Outcome

PENDING_VARIABLE: Final = "BETAKE_PENDING"
RUST_PENDING_PATH: Final = HERE / "rust-pending.txt"
UNFINISHED_EXIT: Final = 1
UNFINISHED_LINE: Final = (
    b"betake: this betake parses commands but cannot send them to the broker yet; "
    b"run the Python betake\n"
)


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


def unfinished(
    case: Case, outcome: Outcome, executable: Path, pending: Path
) -> str | None:
    line = UNFINISHED_LINE if case.streams["stderr"] == "pipe" else b""
    if (
        outcome.exit == UNFINISHED_EXIT
        and outcome.stdout == b""
        and outcome.stderr == line
        and not outcome.connections
    ):
        return None
    return (
        f"case {case.name} is listed in {pending}, so {executable} must only print "
        f"{line!r} to stderr and exit {UNFINISHED_EXIT}; it exited {outcome.exit!r} "
        f"with stdout {outcome.stdout[:200]!r}, stderr {outcome.stderr[:200]!r} "
        f"and {len(outcome.connections)} broker connections"
    )
