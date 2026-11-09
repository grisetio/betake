from __future__ import annotations

import fcntl
import json
import os
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from enum import StrEnum
from pathlib import Path
from types import TracebackType
from typing import Final, Self

from benchmark.switch.arms import ENGINES
from benchmark.switch.safety import (
    AFTER_VISIT_GAP,
    HOURLY_LOAD_LIMIT,
    REPOSITORY,
    SAME_SITE_GAP,
    SAME_VENDOR_GAP,
    SENTINEL_WAIT,
    Observation,
    Outcome,
    SafetyError,
    StopRules,
    Visit,
    public_record,
    vendored,
)
from benchmark.switch.targets import Role, Target

PUBLIC_ROOT: Final = Path.home() / ".local" / "state" / "live-web-benchmark" / "public"
PRODUCT_DATA: Final = Path.home() / ".local" / "share" / "live-web"
LEDGER_FILE: Final = "public.jsonl"
LOCK_FILE: Final = "public.lock"
LOAD_BUDGET: Final = 300
GENTLE_ROLES: Final = frozenset({Role.CONTROL, Role.CONSENT})
GUARDED_ROLES: Final = frozenset({Role.PROTECTED, Role.SEARCH})
GENTLE_PART: Final = "B"
GENTLE_ROUND: Final = 0


class Kind(StrEnum):
    VISIT = "visit"
    LOAD = "load"
    HOLD = "hold"
    ROUND = "round"
    EGRESS = "egress"


def ledger_root(root: Path) -> Path:
    resolved = root.expanduser().resolve()
    for forbidden in (PRODUCT_DATA, REPOSITORY):
        if resolved.is_relative_to(forbidden.expanduser().resolve()):
            raise SafetyError(
                f"the shared public record may not live under {forbidden}"
            )
    return resolved


def moment(value: datetime) -> str:
    return value.isoformat(timespec="microseconds")


def parse_moment(value: object) -> datetime:
    return datetime.fromisoformat(str(value))


class PublicLedger:
    def __init__(self, root: Path = PUBLIC_ROOT) -> None:
        self.root = ledger_root(root)
        self._lock: int | None = None

    @property
    def path(self) -> Path:
        return self.root / LEDGER_FILE

    def __enter__(self) -> Self:
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.root.chmod(0o700)
        descriptor = os.open(self.root / LOCK_FILE, os.O_RDWR | os.O_CREAT, 0o600)
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            os.close(descriptor)
            raise SafetyError(
                "another public command holds the shared public record"
            ) from error
        self._lock = descriptor
        return self

    def __exit__(
        self,
        _type: type[BaseException] | None,
        _error: BaseException | None,
        _traceback: TracebackType | None,
    ) -> None:
        if self._lock is not None:
            fcntl.flock(self._lock, fcntl.LOCK_UN)
            os.close(self._lock)
            self._lock = None

    def records(self) -> list[dict[str, object]]:
        if not self.path.is_file():
            return []
        with self.path.open(encoding="utf-8") as handle:
            return [json.loads(line) for line in handle if line.strip()]

    def append(self, kind: Kind, record: Mapping[str, object]) -> dict[str, object]:
        if self._lock is None:
            raise SafetyError("write the shared public record only while holding it")
        checked = public_record({**record, "kind": kind.value})
        descriptor = os.open(self.path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
        with os.fdopen(descriptor, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(checked, sort_keys=True) + "\n")
            handle.flush()
            os.fsync(handle.fileno())
        return checked


def of_kind(
    records: Iterable[Mapping[str, object]], kind: Kind
) -> list[Mapping[str, object]]:
    return [record for record in records if record.get("kind") == kind.value]


def observation(record: Mapping[str, object]) -> Observation:
    return Observation(
        part=str(record["part"]),
        round_index=int(str(record["round"])),
        site=str(record["site"]),
        role=Role(str(record["role"])),
        outcome=Outcome(str(record["outcome"])),
        vendor=None if record.get("vendor") is None else str(record["vendor"]),
        at=parse_moment(record["ended"]),
        sentinel=bool(record.get("sentinel")),
    )


def history_visit(record: Mapping[str, object]) -> Visit:
    return Visit(
        parse_moment(record["started"]),
        parse_moment(record["ended"]),
        str(record["site"]),
        str(record["listed_vendor"]),
    )


def load_moments(records: Sequence[Mapping[str, object]]) -> list[datetime]:
    moments = [parse_moment(record["at"]) for record in of_kind(records, Kind.LOAD)]
    moments += [
        parse_moment(record["started"])
        for record in of_kind(records, Kind.VISIT)
        if not record.get("loads")
    ]
    return sorted(moments)


@dataclass(frozen=True)
class SharedState:
    visits: tuple[Visit, ...] = ()
    loads: tuple[datetime, ...] = ()
    holds: Mapping[str, datetime] = field(default_factory=dict)
    rounds: Mapping[tuple[str, int], datetime] = field(default_factory=dict)
    rules: StopRules = field(default_factory=StopRules)
    loads_used: int = 0

    @property
    def budget_left(self) -> int:
        return LOAD_BUDGET - self.loads_used


def replay(records: Sequence[Mapping[str, object]]) -> SharedState:
    visits = sorted(of_kind(records, Kind.VISIT), key=lambda item: str(item["ended"]))
    rules = StopRules()
    for record in visits:
        rules.record(observation(record))
    holds: dict[str, datetime] = {}
    for record in of_kind(records, Kind.HOLD):
        site, until = str(record["site"]), parse_moment(record["until"])
        holds[site] = max(holds.get(site, until), until)
    rounds: dict[tuple[str, int], datetime] = {}
    for record in of_kind(records, Kind.ROUND):
        rounds.setdefault(
            (str(record["part"]), int(str(record["round"]))), parse_moment(record["at"])
        )
    return SharedState(
        tuple(history_visit(record) for record in visits),
        tuple(load_moments(records)),
        holds,
        rounds,
        rules,
        sum(max(1, int(str(record.get("loads") or 0))) for record in visits),
    )


def gentle_targets(approved: Iterable[Target]) -> list[Target]:
    return [
        target
        for target in approved
        if target.role in GENTLE_ROLES and not target.sentinel
    ]


def round_zero_failures(
    records: Iterable[Mapping[str, object]], approved: Sequence[Target]
) -> list[str]:
    latest: dict[tuple[str, str], Mapping[str, object]] = {}
    for record in of_kind(records, Kind.VISIT):
        if (
            record.get("part") == GENTLE_PART
            and record.get("round") == GENTLE_ROUND
            and not record.get("sentinel")
        ):
            latest[(str(record["target"]), str(record["engine"]))] = record
    gentle = gentle_targets(approved)
    if not any(target.role is Role.CONTROL for target in gentle):
        return ["the approved list has no control target"]
    failures = []
    for target in gentle:
        for engine in ENGINES:
            record = latest.get((target.key, engine.value))
            if record is None:
                failures.append(f"{target.key} on {engine.value}: not visited")
            elif record.get("outcome") != Outcome.OK.value:
                failures.append(f"{target.key} on {engine.value}: {record['outcome']}")
            elif record.get("match") is not True:
                failures.append(f"{target.key} on {engine.value}: marker not found")
    return failures


def round_zero_passed_at(
    records: Sequence[Mapping[str, object]], approved: Sequence[Target]
) -> datetime | None:
    seen: list[Mapping[str, object]] = []
    for record in sorted(
        of_kind(records, Kind.VISIT), key=lambda item: str(item["ended"])
    ):
        seen.append(record)
        if (
            record.get("part") == GENTLE_PART
            and record.get("round") == GENTLE_ROUND
            and not round_zero_failures(seen, approved)
        ):
            return parse_moment(record["ended"])
    return None


def require_round_zero(
    records: Sequence[Mapping[str, object]], approved: Sequence[Target], target: Target
) -> None:
    if target.role not in GUARDED_ROLES:
        return
    failures = round_zero_failures(records, approved)
    if failures:
        raise SafetyError(
            "protected and search targets wait until round 0 passes on both "
            "engines; " + "; ".join(failures)
        )


def require_budget(state: SharedState, loads: int) -> None:
    if loads > state.budget_left:
        raise SafetyError(
            f"the public load budget of {LOAD_BUDGET} has {state.budget_left} loads "
            f"left; this needs up to {loads}"
        )


def _pacing_violations(
    visits: Sequence[Mapping[str, object]], loads: Sequence[datetime]
) -> list[str]:
    found = []
    ordered = sorted(visits, key=lambda item: str(item["started"]))
    for index, record in enumerate(ordered):
        current = history_visit(record)
        label = f"{record['part']} {record['target']} at {record['started']}"
        for earlier in (history_visit(item) for item in ordered[:index]):
            gap = current.started - earlier.ended
            if gap < AFTER_VISIT_GAP:
                found.append(
                    f"{label} came under {AFTER_VISIT_GAP.seconds} s after a visit"
                )
            if earlier.site == current.site and gap < SAME_SITE_GAP:
                found.append(
                    f"{label} repeated its site within {SAME_SITE_GAP.seconds} s"
                )
            if (
                vendored(current.vendor)
                and earlier.vendor == current.vendor
                and gap < SAME_VENDOR_GAP
            ):
                found.append(
                    f"{label} repeated its vendor within {SAME_VENDOR_GAP.seconds} s"
                )
    for at in loads:
        window = [other for other in loads if at - timedelta(hours=1) < other <= at]
        if len(window) > HOURLY_LOAD_LIMIT:
            found.append(
                f"loads up to {at.isoformat()} exceeded {HOURLY_LOAD_LIMIT} an hour"
            )
            break
    return found


def _held_visits(records: Sequence[Mapping[str, object]]) -> list[str]:
    visits = sorted(of_kind(records, Kind.VISIT), key=lambda item: str(item["started"]))
    holds = of_kind(records, Kind.HOLD)
    found = []
    for record in visits:
        started, site = parse_moment(record["started"]), str(record["site"])
        rules = StopRules()
        for earlier in sorted(
            (item for item in visits if parse_moment(item["ended"]) <= started),
            key=lambda item: str(item["ended"]),
        ):
            rules.record(observation(earlier))
        label = f"{record['part']} {record['target']} at {record['started']}"
        if rules.held(started):
            found.append(f"{label} ran while the stop rules held every site")
        elif rules.retired_site(site, started):
            found.append(f"{label} visited a retired site")
        if any(
            str(hold["site"]) == site
            and parse_moment(hold["at"]) <= started < parse_moment(hold["until"])
            for hold in holds
        ):
            found.append(f"{label} visited a site the broker held")
        if record.get("sentinel") and any(
            item.get("sentinel")
            and item.get("outcome") == Outcome.CHALLENGE.value
            and started - SENTINEL_WAIT < parse_moment(item["ended"]) <= started
            for item in visits
            if item is not record
        ):
            found.append(f"{label} retried the sentinel inside its wait")
    return found


def ledger_violations(
    records: Sequence[Mapping[str, object]], approved: Sequence[Target]
) -> list[str]:
    visits = of_kind(records, Kind.VISIT)
    found = _pacing_violations(visits, load_moments(records))
    found += _held_visits(records)
    found += [
        f"{record['part']} {record['target']} at {record['started']} loaded a page "
        "off the list"
        for record in visits
        if record.get("outcome") == Outcome.OFF_LIST.value
    ]
    passed = round_zero_passed_at(records, approved)
    for record in visits:
        if record.get("role") not in {role.value for role in GUARDED_ROLES}:
            continue
        if passed is None or parse_moment(record["started"]) < passed:
            found.append(
                f"{record['part']} {record['target']} at {record['started']} "
                "loaded a protected page before round 0 passed"
            )
    return found
