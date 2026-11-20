from __future__ import annotations

import dataclasses
import sqlite3
from collections.abc import Mapping

from betake.journal import (
    _USAGE_COLUMNS,
    USAGE_TABLES,
    CommittedEvent,
    PageLoadEvent,
)


def restore_site_column(
    connection: sqlite3.Connection, sites: Mapping[int, str] | None = None
) -> None:
    table = connection.execute(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?",
        ("journal_events",),
    ).fetchone()[0]
    indexes = [
        row[0]
        for row in connection.execute(
            "SELECT sql FROM sqlite_master WHERE type = 'index' "
            "AND tbl_name = 'journal_events' AND sql IS NOT NULL"
        )
    ]
    last_sequence = connection.execute(
        "SELECT seq FROM sqlite_sequence WHERE name = 'journal_events'"
    ).fetchone()
    names = ", ".join(
        row[1] for row in connection.execute("PRAGMA table_info(journal_events)")
    )
    connection.execute("ALTER TABLE journal_events RENAME TO journal_events_current")
    for index in indexes:
        name = index.split()[2]
        connection.execute(f"DROP INDEX {name}")
    connection.execute(table.replace("page_class TEXT", "site TEXT, page_class TEXT"))
    connection.execute(
        f"INSERT INTO journal_events ({names}) "
        f"SELECT {names} FROM journal_events_current"
    )
    connection.execute("DROP TABLE journal_events_current")
    connection.execute("DELETE FROM sqlite_sequence WHERE name = 'journal_events'")
    if last_sequence is not None:
        connection.execute(
            "INSERT INTO sqlite_sequence VALUES ('journal_events', ?)",
            tuple(last_sequence),
        )
    for index in indexes:
        connection.execute(index)
    for sequence, site in (sites or {}).items():
        connection.execute(
            "UPDATE journal_events SET site = ?, record_bytes = record_bytes + ? "
            "WHERE sequence = ?",
            (site, len(site.encode("utf-8")), sequence),
        )


def drop_usage_schema(
    connection: sqlite3.Connection, sites: Mapping[int, str] | None = None
) -> None:
    restore_site_column(connection, sites)
    for name, _ in _USAGE_COLUMNS:
        connection.execute(f"ALTER TABLE journal_events DROP COLUMN {name}")
    for table in USAGE_TABLES:
        connection.execute(f"DROP TABLE {table}")


def as_read_back(record: CommittedEvent) -> CommittedEvent:
    if not isinstance(record.event, PageLoadEvent):
        return record
    return dataclasses.replace(
        record, event=dataclasses.replace(record.event, site=None)
    )
