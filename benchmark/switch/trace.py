from __future__ import annotations

import sqlite3
from collections import Counter
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from datetime import UTC, datetime
from enum import StrEnum
from pathlib import Path
from typing import Final

from benchmark.switch.safety import SafetyError
from live_web.diagnostics import DiagnosticStage

JOURNAL_FILE: Final = Path("journal") / "operational-journal.sqlite3"
MICROSECONDS: Final = 1_000_000
TOOL_FAULT_CODES: Final = frozenset(
    {
        "browser_crashed",
        "browser_unavailable",
        "browser_cannot_start",
        "browser_state_changed",
        "observation_failed",
        "unknown_outcome",
        "unsupported_operation",
        "journal_failed",
        "not_running",
        "incompatible_protocol",
        "identity_incompatible",
        "profile_in_use",
        "navigation_failed",
        "queue_timeout",
    }
)
FAULT_EVENTS: Final = frozenset(
    {"driver.failure", "browser.failed", "browser.recovery_started"}
)
REFUSAL_STAGES: Final = frozenset({DiagnosticStage.TARGET_VALIDATION.value})
REFUSAL_EVENT: Final = "driver.refusal"


class Attribution(StrEnum):
    PASSED = "passed"
    TOOL = "tool"
    AGENT = "agent"
    TIMEOUT = "timeout"


@dataclass(frozen=True)
class Row:
    event_type: str
    operation: str | None = None
    outcome: str | None = None
    error_code: str | None = None
    queue_us: int | None = None
    execution_us: int | None = None
    site: str | None = None
    page_class: str | None = None
    vendor: str | None = None
    challenge_outcome: str | None = None
    stage: str | None = None
    cause: str | None = None
    timestamp_us: int | None = None


@dataclass(frozen=True)
class Trace:
    requests: int = 0
    tool_seconds: float = 0.0
    error_codes: Mapping[str, int] = field(default_factory=dict)
    fault_events: Mapping[str, int] = field(default_factory=dict)
    operations: Mapping[str, int] = field(default_factory=dict)
    page_loads: tuple[Mapping[str, str | None], ...] = ()

    @property
    def tool_faults(self) -> int:
        return sum(
            count
            for code, count in self.error_codes.items()
            if code in TOOL_FAULT_CODES
        ) + sum(
            count for event, count in self.fault_events.items() if event in FAULT_EVENTS
        )

    def to_json(self) -> dict[str, object]:
        return {
            "requests": self.requests,
            "tool_seconds": round(self.tool_seconds, 3),
            "error_codes": dict(self.error_codes),
            "fault_events": dict(self.fault_events),
            "tool_faults": self.tool_faults,
            "operations": dict(self.operations),
            "page_loads": [dict(load) for load in self.page_loads],
        }


def read_only_uri(path: Path) -> str:
    return f"{path.resolve().as_uri()}?mode=ro"


def load_moment(timestamp_us: int | None) -> str | None:
    if timestamp_us is None:
        return None
    return datetime.fromtimestamp(timestamp_us / MICROSECONDS, UTC).isoformat(
        timespec="microseconds"
    )


def summarize(rows: Iterable[Row], keep_loads: bool = False) -> Trace:
    requests = 0
    spans_us = 0
    codes: Counter[str] = Counter()
    faults: Counter[str] = Counter()
    operations: Counter[str] = Counter()
    loads = []
    for row in rows:
        if row.event_type == "request.terminal":
            requests += 1
            spans_us += (row.queue_us or 0) + (row.execution_us or 0)
            if row.operation:
                operations[row.operation] += 1
            if row.error_code:
                codes[row.error_code] += 1
        elif row.event_type == "driver.failure" and row.stage in REFUSAL_STAGES:
            faults[REFUSAL_EVENT] += 1
        elif row.event_type in FAULT_EVENTS:
            faults[row.event_type] += 1
        elif row.event_type == "page.load" and keep_loads:
            loads.append(
                {
                    "site": row.site,
                    "page_class": row.page_class,
                    "vendor": row.vendor,
                    "challenge_outcome": row.challenge_outcome,
                    "at": load_moment(row.timestamp_us),
                }
            )
    return Trace(
        requests,
        spans_us / 1_000_000,
        dict(codes),
        dict(faults),
        dict(operations),
        tuple(loads),
    )


def read_rows(data_dir: Path) -> list[Row]:
    path = data_dir / JOURNAL_FILE
    if not path.is_file():
        return []
    connection = sqlite3.connect(read_only_uri(path), uri=True)
    try:
        connection.row_factory = sqlite3.Row
        found = connection.execute(
            "SELECT event_type, operation, outcome, error_code, queue_duration_us,"
            " execution_duration_us, site, page_class, vendor, challenge_outcome,"
            " diagnostic_stage, sanitized_cause, timestamp_us"
            " FROM journal_events ORDER BY sequence"
        ).fetchall()
    finally:
        connection.close()
    return [
        Row(
            row["event_type"],
            row["operation"],
            row["outcome"],
            row["error_code"],
            row["queue_duration_us"],
            row["execution_duration_us"],
            row["site"],
            row["page_class"],
            row["vendor"],
            row["challenge_outcome"],
            row["diagnostic_stage"],
            row["sanitized_cause"],
            row["timestamp_us"],
        )
        for row in found
    ]


def attribute(success: bool, timed_out: bool, trace: Trace) -> Attribution:
    if success:
        return Attribution.PASSED
    if trace.tool_faults:
        return Attribution.TOOL
    if timed_out:
        return Attribution.TIMEOUT
    return Attribution.AGENT


def breaker_holds(data_dir: Path) -> dict[str, datetime]:
    path = data_dir / JOURNAL_FILE
    if not path.is_file():
        raise SafetyError(f"the isolated journal at {path} is missing")
    connection = sqlite3.connect(read_only_uri(path), uri=True)
    try:
        found = connection.execute(
            "SELECT site, reopens_at FROM site_breaker"
        ).fetchall()
    except sqlite3.Error as error:
        raise SafetyError(
            f"the isolated journal's site breakers are unreadable: {error}"
        ) from error
    finally:
        connection.close()
    return {
        str(site): datetime.fromtimestamp(int(reopens), UTC) for site, reopens in found
    }
