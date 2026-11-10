from __future__ import annotations

import re
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Final

from benchmark.switch.targets import Role

HOURLY_LOAD_LIMIT: Final = 60
SAME_SITE_GAP: Final = timedelta(seconds=150)
SAME_VENDOR_GAP: Final = timedelta(seconds=25)
AFTER_VISIT_GAP: Final = timedelta(seconds=20)
ROUND_GAP: Final = timedelta(hours=3)
SENTINEL_WAIT: Final = timedelta(minutes=45)
SENTINEL_WAITS_PER_DAY: Final = 3
BLOCK_RETIREMENT: Final = timedelta(hours=24)
DAY_HOLD: Final = timedelta(hours=24)
CONTROL_BLOCK_STOP: Final = timedelta(hours=48)
UNACKNOWLEDGED: Final = datetime.max.replace(tzinfo=UTC)
CONTROL_BLOCK_MESSAGE: Final = (
    "stopped for at least 48 hours: a control site blocked; tell the user, who "
    "acknowledges it with the acknowledge command before anything runs again"
)
GENERIC_VENDORS: Final = frozenset(
    {
        "none",
        "unattributed",
        "consent",
        "origin",
        "origin_or_waf",
        "unidentified",
        "account",
    }
)


class SafetyError(RuntimeError):
    pass


@dataclass(frozen=True)
class Visit:
    started: datetime
    ended: datetime
    site: str
    vendor: str


def vendored(vendor: str | None) -> bool:
    return vendor is not None and vendor not in GENERIC_VENDORS


def vendor_key(vendor: str | None, site: str) -> str:
    return vendor if vendor is not None and vendored(vendor) else f"site:{site}"


def _hourly_slot(loads: Sequence[datetime], earliest: datetime) -> datetime:
    while True:
        window = [at for at in loads if earliest - timedelta(hours=1) < at <= earliest]
        if len(window) < HOURLY_LOAD_LIMIT:
            return earliest
        earliest = min(window) + timedelta(hours=1)


def earliest_visit(
    visits: Sequence[Visit],
    loads: Sequence[datetime],
    site: str,
    vendor: str,
    now: datetime,
    holds: Mapping[str, datetime] | None = None,
) -> datetime:
    earliest = now
    for visit in visits:
        earliest = max(earliest, visit.ended + AFTER_VISIT_GAP)
        if visit.site == site:
            earliest = max(earliest, visit.ended + SAME_SITE_GAP)
        if vendored(vendor) and visit.vendor == vendor:
            earliest = max(earliest, visit.ended + SAME_VENDOR_GAP)
    hold = (holds or {}).get(site)
    if hold is not None:
        earliest = max(earliest, hold)
    return _hourly_slot(loads, earliest)


def earliest_round(rounds_started: Iterable[datetime], now: datetime) -> datetime:
    started = list(rounds_started)
    if not started:
        return now
    return max(now, max(started) + ROUND_GAP)


class Outcome(StrEnum):
    OK = "ok"
    CHALLENGE = "challenge"
    BLOCKED = "blocked"
    DEGRADED = "degraded"
    ERROR = "error"
    UNKNOWN = "unknown"
    OFF_LIST = "off_list"


class Stop(StrEnum):
    CONTINUE = "continue"
    RETIRE_SITE = "retire_site"
    SENTINEL_WAIT = "sentinel_wait"
    END_DAY = "end_day"
    STOP_RUN = "stop_run"


@dataclass(frozen=True)
class Observation:
    part: str
    round_index: int
    site: str
    role: Role
    outcome: Outcome
    vendor: str | None
    at: datetime
    sentinel: bool = False


@dataclass
class StopRules:
    retired: dict[str, datetime | None] = field(default_factory=dict)
    challenged_vendors: dict[tuple[str, int], set[str]] = field(default_factory=dict)
    day_ended: datetime | None = None
    run_stopped_until: datetime | None = None
    control_blocked: str | None = None
    sentinel_challenges: list[datetime] = field(default_factory=list)

    def acknowledge(self, site: str) -> None:
        if site == self.control_blocked:
            self.control_blocked = None

    def held_until(self, now: datetime) -> datetime | None:
        holds = []
        if self.control_blocked is not None:
            holds.append(UNACKNOWLEDGED)
        if self.run_stopped_until is not None and now < self.run_stopped_until:
            holds.append(self.run_stopped_until)
        if self.day_ended is not None and now < self.day_ended + DAY_HOLD:
            holds.append(self.day_ended + DAY_HOLD)
        return max(holds) if holds else None

    def held(self, now: datetime) -> bool:
        return self.held_until(now) is not None

    def retired_site(self, site: str, now: datetime) -> bool:
        if site not in self.retired:
            return False
        until = self.retired[site]
        return until is None or now < until

    def available(self, site: str, now: datetime) -> bool:
        return not self.held(now) and not self.retired_site(site, now)

    def _retire(self, site: str, until: datetime) -> None:
        if site in self.retired and self.retired[site] is None:
            return
        self.retired[site] = max(self.retired.get(site) or until, until)

    def record(self, observed: Observation) -> Stop:
        at, site = observed.at, observed.site
        if observed.outcome is Outcome.BLOCKED and observed.role is Role.CONTROL:
            self.run_stopped_until = at + CONTROL_BLOCK_STOP
            self.control_blocked = site
            return Stop.STOP_RUN
        if observed.outcome in (Outcome.OFF_LIST, Outcome.UNKNOWN):
            self.retired[site] = None
            return Stop.RETIRE_SITE
        if observed.outcome is Outcome.BLOCKED:
            self._retire(site, at + BLOCK_RETIREMENT)
            if observed.sentinel:
                self.day_ended = at
                return Stop.END_DAY
            return Stop.RETIRE_SITE
        if observed.outcome is not Outcome.CHALLENGE:
            return Stop.CONTINUE
        if observed.sentinel:
            recent = [when for when in self.sentinel_challenges if at - when < DAY_HOLD]
            self.sentinel_challenges = [*recent, at]
            if len(self.sentinel_challenges) > SENTINEL_WAITS_PER_DAY:
                self.day_ended = at
                return Stop.END_DAY
            return Stop.SENTINEL_WAIT
        if observed.role is Role.SEARCH:
            self.day_ended = at
            return Stop.END_DAY
        vendors = self.challenged_vendors.setdefault(
            (observed.part, observed.round_index), set()
        )
        vendors.add(vendor_key(observed.vendor, site))
        if len(vendors) >= 2:
            self.day_ended = at
            return Stop.END_DAY
        return Stop.CONTINUE


class Shape(StrEnum):
    SITE = "site"
    CODE = "code"
    KEY = "key"
    MOMENT = "moment"
    PART = "part"
    INTEGER = "integer"
    NUMBER = "number"
    FLAG = "flag"
    CODE_COUNTS = "code_counts"
    CODES = "codes"


SITE_TEXT: Final = re.compile(r"[a-z0-9.-]+")
CODE_TEXT: Final = re.compile(r"[a-z_:]+")
KEY_TEXT: Final = re.compile(r"[a-z0-9-]+")
MOMENT_TEXT: Final = re.compile(
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,6})?\+00:00"
)
PART_NAMES: Final = frozenset({"A", "B", "C", "D"})
FORBIDDEN_TEXT: Final = re.compile(r"[/?=@&]")
FREE_TEXT_LIMIT: Final = 64
FIELD_SHAPES: Final[Mapping[str, Shape]] = {
    "kind": Shape.CODE,
    "part": Shape.PART,
    "target": Shape.KEY,
    "engine": Shape.KEY,
    "harness": Shape.KEY,
    "site": Shape.SITE,
    "vendor": Shape.CODE,
    "listed_vendor": Shape.CODE,
    "role": Shape.CODE,
    "round": Shape.INTEGER,
    "order": Shape.INTEGER,
    "trial": Shape.INTEGER,
    "loads": Shape.INTEGER,
    "at": Shape.MOMENT,
    "started": Shape.MOMENT,
    "ended": Shape.MOMENT,
    "until": Shape.MOMENT,
    "outcome": Shape.CODE,
    "page_class": Shape.CODE,
    "challenge_kind": Shape.CODE,
    "challenge_outcome": Shape.CODE,
    "attribution": Shape.CODE,
    "stop": Shape.CODE,
    "reason": Shape.CODE,
    "measure": Shape.CODE,
    "journal": Shape.CODE,
    "match": Shape.FLAG,
    "success": Shape.FLAG,
    "sentinel": Shape.FLAG,
    "settle_seconds": Shape.NUMBER,
    "open_seconds": Shape.NUMBER,
    "read_seconds": Shape.NUMBER,
    "tool_seconds": Shape.NUMBER,
    "wall_seconds": Shape.NUMBER,
    "read_chars": Shape.INTEGER,
    "tree_bytes": Shape.INTEGER,
    "named_controls": Shape.INTEGER,
    "refs": Shape.INTEGER,
    "media": Shape.INTEGER,
    "tool_calls": Shape.INTEGER,
    "model_calls": Shape.INTEGER,
    "prompt_tokens": Shape.INTEGER,
    "output_tokens": Shape.INTEGER,
    "window_hours": Shape.INTEGER,
    "page_loads": Shape.INTEGER,
    "protected_site_loads": Shape.INTEGER,
    "pushback_by_vendor": Shape.CODE_COUNTS,
    "error_codes": Shape.CODES,
    "window": Shape.KEY,
    "intent": Shape.KEY,
    "reserved": Shape.INTEGER,
    "roots": Shape.INTEGER,
    "processes": Shape.INTEGER,
}
VISIT_FIELDS: Final = frozenset(FIELD_SHAPES)


def _text(value: object, pattern: re.Pattern[str]) -> bool:
    return (
        isinstance(value, str)
        and len(value) <= FREE_TEXT_LIMIT
        and pattern.fullmatch(value) is not None
        and FORBIDDEN_TEXT.search(value) is None
    )


def _integer(value: object) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _code_counts(value: object) -> bool:
    return isinstance(value, Mapping) and all(
        _text(key, CODE_TEXT) and _integer(count) for key, count in value.items()
    )


def fits(shape: Shape, value: object) -> bool:
    match shape:
        case Shape.SITE:
            return _text(value, SITE_TEXT)
        case Shape.CODE:
            return _text(value, CODE_TEXT)
        case Shape.KEY:
            return _text(value, KEY_TEXT)
        case Shape.MOMENT:
            return _text(value, MOMENT_TEXT)
        case Shape.PART:
            return value in PART_NAMES
        case Shape.INTEGER:
            return _integer(value)
        case Shape.NUMBER:
            return _integer(value) or isinstance(value, float)
        case Shape.FLAG:
            return isinstance(value, bool)
        case Shape.CODE_COUNTS:
            return _code_counts(value)
        case Shape.CODES:
            return _code_counts(value) or (
                isinstance(value, list)
                and all(_text(item, CODE_TEXT) for item in value)
            )


def public_record(record: Mapping[str, object]) -> dict[str, object]:
    unknown = sorted(str(name) for name in record if name not in FIELD_SHAPES)
    if unknown:
        raise SafetyError("public results may not store " + ", ".join(unknown))
    for name, value in record.items():
        if value is not None and not fits(FIELD_SHAPES[name], value):
            raise SafetyError(f"{name} does not fit its public shape")
    return dict(record)


REPOSITORY: Final = Path(__file__).resolve().parents[2]


def results_outside_tree(path: Path, repository: Path = REPOSITORY) -> Path:
    resolved = path.expanduser().resolve()
    if resolved.is_relative_to(repository.resolve()):
        raise SafetyError(
            f"{path} lies inside the repository; write results outside it"
        )
    return resolved
