from __future__ import annotations

from pathlib import Path
from typing import Final

from benchmark.isolation import IsolationError

REPOSITORY: Final = Path(__file__).resolve().parents[2]


def results_outside_tree(path: Path, repository: Path = REPOSITORY) -> Path:
    resolved = path.expanduser().resolve()
    if resolved.is_relative_to(repository.resolve()):
        raise IsolationError(
            f"{path} lies inside the repository; write results outside it"
        )
    return resolved
