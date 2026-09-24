from __future__ import annotations

import fnmatch
from pathlib import Path

RUNTIME_ARTIFACT_CASES = (
    ("*.db", "runtime.db"),
    ("*.sqlite", "runtime.sqlite"),
    ("*.sqlite3", "runtime.sqlite3"),
    ("*-wal", "runtime.sqlite3-wal"),
    ("*-shm", "runtime.sqlite3-shm"),
    ("*-journal", "runtime.sqlite3-journal"),
)
RUNTIME_ARTIFACT_PATTERNS = tuple(pattern for pattern, _ in RUNTIME_ARTIFACT_CASES)
RUNTIME_ARTIFACT_CANDIDATES = tuple(
    candidate for _, candidate in RUNTIME_ARTIFACT_CASES
)
SQLITE_MAGIC = b"SQLite format 3\x00"
WAL_MAGICS = (b"\x37\x7f\x06\x82", b"\x37\x7f\x06\x83")
ROLLBACK_JOURNAL_MAGIC = b"\xd9\xd5\x05\xf9\x20\xa1\x63\xd7"


def is_runtime_artifact(path: str | Path) -> bool:
    artifact = Path(path)
    name = artifact.name
    return "capture" in artifact.parts or any(
        fnmatch.fnmatch(name, pattern) for pattern in RUNTIME_ARTIFACT_PATTERNS
    )


def contains_runtime_artifact_signature(payload: bytes) -> bool:
    return (
        SQLITE_MAGIC in payload
        or payload.startswith(WAL_MAGICS)
        or payload.startswith(ROLLBACK_JOURNAL_MAGIC)
    )
