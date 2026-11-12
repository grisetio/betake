from __future__ import annotations

from collections.abc import Iterable
from typing import Final

from benchmark.fixtures import Visit
from benchmark.switch.trace import Row

MICROSECONDS: Final = 1_000_000
TERMINAL_EVENT: Final = "request.terminal"


def timeline(
    rows: Iterable[Row], visits: Iterable[Visit], started: float
) -> list[dict[str, object]]:
    entries: list[dict[str, object]] = []
    for row in rows:
        if row.event_type != TERMINAL_EVENT or row.timestamp_us is None:
            continue
        ended = row.timestamp_us / MICROSECONDS
        spent = ((row.queue_us or 0) + (row.execution_us or 0)) / MICROSECONDS
        entries.append(
            {
                "at": round(ended - spent - started, 3),
                "ended": round(ended - started, 3),
                "broker": row.operation,
                "error_code": row.error_code,
            }
        )
    entries.extend(
        {"at": round(visit.at - started, 3), "site": f"{visit.method} {visit.path}"}
        for visit in visits
    )
    return sorted(entries, key=lambda entry: float(str(entry["at"])))
