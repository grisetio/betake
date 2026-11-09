from __future__ import annotations

import re
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Final

from benchmark.switch.targets import Role, Target

HOURLY_LOAD_LIMIT: Final = 60
SAME_SITE_GAP: Final = timedelta(seconds=150)
SAME_VENDOR_GAP: Final = timedelta(seconds=25)
AFTER_VISIT_GAP: Final = timedelta(seconds=20)
ROUND_GAP: Final = timedelta(hours=3)
QUIET_EGRESS: Final = timedelta(hours=48)
SENTINEL_WAIT: Final = timedelta(minutes=45)
SENTINEL_WAITS_PER_DAY: Final = 3
BLOCK_RETIREMENT: Final = timedelta(hours=24)
CONTROL_BLOCK_STOP: Final = timedelta(hours=48)
UNVENDORED: Final = frozenset({"none", "unattributed", "consent"})


class SafetyError(RuntimeError):
    pass


@dataclass(frozen=True)
class Visit:
    at: datetime
    site: str
    vendor: str
    round_index: int


def vendored(vendor: str) -> bool:
    return vendor not in UNVENDORED


def earliest_visit(
    history: Sequence[Visit], site: str, vendor: str, now: datetime
) -> datetime:
    earliest = now
    for visit in history:
        earliest = max(earliest, visit.at + AFTER_VISIT_GAP)
        if visit.site == site:
            earliest = max(earliest, visit.at + SAME_SITE_GAP)
        if vendored(vendor) and visit.vendor == vendor:
            earliest = max(earliest, visit.at + SAME_VENDOR_GAP)
    while True:
        window = [
            visit
            for visit in history
            if earliest - timedelta(hours=1) < visit.at <= earliest
        ]
        if len(window) < HOURLY_LOAD_LIMIT:
            return earliest
        earliest = min(visit.at for visit in window) + timedelta(hours=1)


def earliest_round(rounds_started: Sequence[datetime], now: datetime) -> datetime:
    same_day = [start for start in rounds_started if start.date() == now.date()]
    if not same_day:
        return now
    return max(now, max(same_day) + ROUND_GAP)


def require_quiet_egress(quiet_since: datetime | None, now: datetime) -> None:
    if quiet_since is None:
        raise SafetyError(
            "state since when this egress has had no protected-site automation"
        )
    if now - quiet_since < QUIET_EGRESS:
        raise SafetyError("the egress has not been quiet for 48 hours")


class Outcome(StrEnum):
    OK = "ok"
    CONSENT = "consent"
    CHALLENGE = "challenge"
    BLOCKED = "blocked"
    DEGRADED = "degraded"
    ERROR = "error"


class Stop(StrEnum):
    CONTINUE = "continue"
    RETIRE_SITE = "retire_site"
    END_DAY = "end_day"
    STOP_RUN = "stop_run"


@dataclass
class StopRules:
    retired: dict[str, datetime] = field(default_factory=dict)
    challenged_vendors: dict[int, set[str]] = field(default_factory=dict)
    day_ended: datetime | None = None
    run_stopped_until: datetime | None = None
    sentinel_waits: dict[str, int] = field(default_factory=dict)

    def available(self, target: Target, now: datetime) -> bool:
        if self.run_stopped_until is not None and now < self.run_stopped_until:
            return False
        if self.day_ended is not None and self.day_ended.date() == now.date():
            return False
        until = self.retired.get(target.key)
        return until is None or now >= until

    def record(
        self, target: Target, round_index: int, outcome: Outcome, now: datetime
    ) -> Stop:
        if outcome is Outcome.BLOCKED and target.role is Role.CONTROL:
            self.run_stopped_until = now + CONTROL_BLOCK_STOP
            return Stop.STOP_RUN
        if outcome is Outcome.BLOCKED:
            self.retired[target.key] = now + BLOCK_RETIREMENT
            return Stop.RETIRE_SITE
        if outcome is Outcome.CHALLENGE:
            if target.role is Role.SEARCH:
                self.day_ended = now
                return Stop.END_DAY
            vendors = self.challenged_vendors.setdefault(round_index, set())
            vendors.add(target.vendor)
            if len(vendors) >= 2:
                self.day_ended = now
                return Stop.END_DAY
        return Stop.CONTINUE

    def held(self, now: datetime) -> bool:
        if self.run_stopped_until is not None and now < self.run_stopped_until:
            return True
        return self.day_ended is not None and self.day_ended.date() == now.date()

    def sentinel(self, outcome: Outcome, now: datetime) -> timedelta | None:
        if outcome is not Outcome.CHALLENGE and outcome is not Outcome.BLOCKED:
            return timedelta(0)
        day = now.date().isoformat()
        waits = self.sentinel_waits.get(day, 0)
        if waits >= SENTINEL_WAITS_PER_DAY:
            self.day_ended = now
            return None
        self.sentinel_waits[day] = waits + 1
        return SENTINEL_WAIT


VISIT_FIELDS: Final = frozenset(
    {
        "part",
        "target",
        "site",
        "engine",
        "round",
        "order",
        "at",
        "outcome",
        "page_class",
        "challenge_kind",
        "challenge_outcome",
        "vendor",
        "marker",
        "match",
        "settle_seconds",
        "open_seconds",
        "read_seconds",
        "read_chars",
        "tree_bytes",
        "named_controls",
        "refs",
        "media",
        "stop",
        "trial",
        "harness",
        "success",
        "tool_calls",
        "model_calls",
        "prompt_tokens",
        "output_tokens",
        "tool_seconds",
        "wall_seconds",
        "attribution",
        "error_codes",
    }
)
FREE_TEXT_LIMIT: Final = 64
URL_TEXT: Final = re.compile(r"[a-z][a-z0-9+.-]*://|www\.", re.IGNORECASE)


def public_record(record: Mapping[str, object]) -> dict[str, object]:
    unknown = sorted(set(record) - VISIT_FIELDS)
    if unknown:
        raise SafetyError("public results may not store " + ", ".join(unknown))
    for name, value in record.items():
        for text in _strings(value):
            if len(text) > FREE_TEXT_LIMIT or URL_TEXT.search(text):
                raise SafetyError(f"{name} looks like page data")
    return dict(record)


def _strings(value: object) -> Iterable[str]:
    if isinstance(value, str):
        yield value
    elif isinstance(value, Mapping):
        for item in value.values():
            yield from _strings(item)
    elif isinstance(value, (list, tuple)):
        for item in value:
            yield from _strings(item)


REPOSITORY: Final = Path(__file__).resolve().parents[2]


def results_outside_tree(path: Path, repository: Path = REPOSITORY) -> Path:
    resolved = path.expanduser().resolve()
    if resolved.is_relative_to(repository.resolve()):
        raise SafetyError(
            f"{path} lies inside the repository; write results outside it"
        )
    return resolved
