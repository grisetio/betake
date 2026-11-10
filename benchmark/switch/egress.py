from __future__ import annotations

import sqlite3
from collections import Counter
from collections.abc import Callable, Collection, Mapping
from datetime import datetime, timedelta
from pathlib import Path
from typing import Final

from benchmark.switch.safety import public_record
from benchmark.switch.store import EGRESS_FILE, RunStore
from benchmark.switch.trace import read_only_uri
from live_web.page_classifier import PageClass

EGRESS_WINDOW: Final = timedelta(hours=48)
PAGE_LOAD_EVENT: Final = "page.load"
PUSHBACK_CLASSES: Final = frozenset(
    {
        PageClass.CHALLENGE.value,
        PageClass.BLOCKED.value,
        PageClass.VERIFICATION.value,
    }
)
MICROSECONDS: Final = 1_000_000

EgressCounter = Callable[[datetime], Mapping[str, object]]


def egress_counts(
    journal: Path | None, protected_sites: Collection[str], now: datetime
) -> dict[str, object]:
    window: dict[str, object] = {
        "window_hours": int(EGRESS_WINDOW.total_seconds() // 3600)
    }
    if journal is None:
        return window | {"journal": "not_given"}
    since = int((now - EGRESS_WINDOW).timestamp() * MICROSECONDS)
    try:
        connection = sqlite3.connect(read_only_uri(journal), uri=True)
        try:
            rows = connection.execute(
                "SELECT site, page_class, vendor FROM journal_events"
                " WHERE event_type = ? AND timestamp_us >= ?",
                (PAGE_LOAD_EVENT, since),
            ).fetchall()
        finally:
            connection.close()
    except sqlite3.Error:
        return window | {"journal": "unreadable"}
    sites = set(protected_sites)
    pushback = Counter(
        vendor or "unattributed"
        for _site, page_class, vendor in rows
        if page_class in PUSHBACK_CLASSES
    )
    return window | {
        "journal": "read",
        "page_loads": len(rows),
        "protected_site_loads": sum(
            1 for site, _class, _vendor in rows if site in sites
        ),
        "pushback_by_vendor": dict(sorted(pushback.items())),
    }


def record_egress(
    store: RunStore,
    part: str,
    round_index: int,
    at: datetime,
    counts: Mapping[str, object],
) -> None:
    store.append(
        EGRESS_FILE,
        public_record(
            {
                "part": part,
                "round": round_index,
                "at": at.isoformat(timespec="seconds"),
                **counts,
            }
        ),
    )


def recorded_rounds(store: RunStore, part: str) -> set[int]:
    return {
        int(str(record["round"]))
        for record in store.records(EGRESS_FILE)
        if record.get("part") == part
    }
