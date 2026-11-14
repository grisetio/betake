from __future__ import annotations

import sqlite3

from betake.journal import _USAGE_COLUMNS, USAGE_TABLES


def drop_usage_schema(connection: sqlite3.Connection) -> None:
    for name, _ in _USAGE_COLUMNS:
        connection.execute(f"ALTER TABLE journal_events DROP COLUMN {name}")
    for table in USAGE_TABLES:
        connection.execute(f"DROP TABLE {table}")
