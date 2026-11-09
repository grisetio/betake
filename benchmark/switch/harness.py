from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Harness:
    name: str
    model: str
    executable: str
    skill_dir: Path
    executable_dir: Path
    timeout_seconds: float
