from __future__ import annotations

import sqlite3
from collections.abc import Mapping
from contextlib import closing
from pathlib import Path, PurePosixPath
from typing import Final

JOURNAL_FILE: Final = PurePosixPath("data/journal/operational-journal.sqlite3")
EVENT_COLUMNS: Final = (
    "sequence",
    "timestamp_us",
    "event_type",
    "broker_instance_id",
    "trace_id",
    "scope_kind",
    "workspace_id",
    "operation",
    "browser_generation",
    "outcome",
    "error_code",
    "queue_duration_us",
    "execution_duration_us",
    "state_domain",
    "state_from",
    "state_to",
    "diagnostic_stage",
    "sanitized_cause",
    "event_count",
    "record_bytes",
    "artifact_id",
    "page_class",
    "vendor",
    "rule",
    "http_status",
    "page_flags",
    "launch_config",
    "browser_mode",
    "browser_build",
    "addons",
    "identity_digest",
    "challenge_outcome",
    "usage_tab",
    "ref_origin",
    "ref_age",
    "result_flags",
    "late_download_after",
    "hint_tags",
    "hint_followed",
    "gap_ms",
    "stderr_discarded",
    "skill_hash",
)
METADATA_COLUMNS: Final = ("singleton", "schema_version", "pruning_occurred")
QUERIES: Final[Mapping[str, tuple[tuple[str, ...], str]]] = {
    "events": (
        EVENT_COLUMNS,
        f"SELECT {', '.join(EVENT_COLUMNS)} FROM journal_events ORDER BY sequence",
    ),
    "metadata": (
        METADATA_COLUMNS,
        f"SELECT {', '.join(METADATA_COLUMNS)} FROM journal_metadata",
    ),
}


class JournalUnreadable(RuntimeError):
    pass


def read_rows(root: Path, query: str, *, settled: bool) -> list[dict[str, object]]:
    path = root / JOURNAL_FILE
    if not path.is_file():
        raise JournalUnreadable(f"there is no journal at {JOURNAL_FILE}")
    columns, sql = QUERIES[query]
    options = "mode=ro&immutable=1" if settled else "mode=ro"
    try:
        with closing(sqlite3.connect(f"{path.as_uri()}?{options}", uri=True)) as db:
            rows = db.execute(sql).fetchall()
    except sqlite3.Error as error:
        raise JournalUnreadable(f"the journal cannot be read: {error}") from error
    return [dict(zip(columns, row, strict=True)) for row in rows]


def stored_row(query: str, row: Mapping[str, object]) -> dict[str, object]:
    return {column: value for column, value in row.items() if value is not None}


def full_row(query: str, row: Mapping[str, object]) -> dict[str, object]:
    columns, _ = QUERIES[query]
    return {column: row.get(column) for column in columns}
