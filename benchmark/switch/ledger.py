from __future__ import annotations

import fcntl
import json
import os
import pwd
import shlex
import sys
from collections.abc import Collection, Iterable, Mapping, Sequence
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


def account_home() -> Path:
    return Path(pwd.getpwuid(os.getuid()).pw_dir)


def require_account_home() -> Path:
    home = account_home()
    if Path.home().resolve() != home.resolve():
        raise SafetyError(
            f"HOME is {Path.home()}, not this account's home {home}; the shared "
            "public record and the sandbox rules use the account's home"
        )
    return home


PUBLIC_ROOT: Final = (
    account_home() / ".local" / "state" / "live-web-benchmark" / "public"
)
PRODUCT_DATA: Final = account_home() / ".local" / "share" / "live-web"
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
    INTENT = "intent"
    ACKNOWLEDGE = "acknowledge"
    REAP = "reap"


class TornLedger(SafetyError):
    pass


def recovery_command(path: Path, offset: int) -> str:
    return shlex.join(
        [
            sys.executable,
            "-c",
            f"import os; os.truncate({str(path)!r}, {offset})",
        ]
    )


def parse_ledger(path: Path) -> list[dict[str, object]]:
    data = path.read_bytes()
    records: list[dict[str, object]] = []
    offset = 0
    for line in data.splitlines(keepends=True):
        start, offset = offset, offset + len(line)
        if not line.strip():
            continue
        try:
            record = json.loads(line)
        except ValueError as error:
            if offset == len(data) and not line.endswith(b"\n"):
                raise TornLedger(
                    f"the last line of {path} is torn, so a run ended mid-write; "
                    "read it, then drop it with: " + recovery_command(path, start)
                ) from error
            raise SafetyError(
                f"{path} has an unreadable line at byte {start}; repair it by hand"
            ) from error
        if not isinstance(record, dict):
            raise SafetyError(f"{path} has a line at byte {start} that is not a record")
        records.append(record)
    return records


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
        return parse_ledger(self.path)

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


def in_window(record: Mapping[str, object], window: str | None) -> bool:
    return window is None or record.get("window") == window


def orphan_intents(
    records: Sequence[Mapping[str, object]], pending: Collection[str] = ()
) -> list[Mapping[str, object]]:
    finished = {
        str(record["intent"])
        for record in of_kind(records, Kind.VISIT)
        if record.get("intent") is not None
    }
    return [
        record
        for record in of_kind(records, Kind.INTENT)
        if str(record["intent"]) not in finished
        and str(record["intent"]) not in pending
    ]


def orphan_visit(record: Mapping[str, object]) -> dict[str, object]:
    return {
        **record,
        "kind": Kind.VISIT.value,
        "ended": record["started"],
        "outcome": Outcome.UNKNOWN.value,
        "loads": record.get("reserved"),
        "vendor": None,
    }


def settled_visits(
    records: Sequence[Mapping[str, object]], pending: Collection[str] = ()
) -> list[Mapping[str, object]]:
    return sorted(
        [
            *of_kind(records, Kind.VISIT),
            *(orphan_visit(record) for record in orphan_intents(records, pending)),
        ],
        key=lambda item: str(item["ended"]),
    )


def load_moments(
    records: Sequence[Mapping[str, object]], pending: Collection[str] = ()
) -> list[datetime]:
    moments = [parse_moment(record["at"]) for record in of_kind(records, Kind.LOAD)]
    for record in of_kind(records, Kind.VISIT):
        if not record.get("loads"):
            moments.append(parse_moment(record["started"]))
    for record in orphan_intents(records, pending):
        moments += [parse_moment(record["started"])] * max(
            1, int(str(record.get("reserved") or 0))
        )
    return sorted(moments)


def stop_rules(
    records: Sequence[Mapping[str, object]],
    pending: Collection[str] = (),
    before: datetime | None = None,
) -> StopRules:
    events: list[tuple[str, int, Mapping[str, object]]] = [
        (str(record["ended"]), 0, record) for record in settled_visits(records, pending)
    ]
    events += [
        (str(record["at"]), 1, record) for record in of_kind(records, Kind.ACKNOWLEDGE)
    ]
    rules = StopRules()
    for at, _order, record in sorted(events, key=lambda item: item[:2]):
        if before is not None and parse_moment(at) > before:
            break
        if record.get("kind") == Kind.ACKNOWLEDGE.value:
            rules.acknowledge(str(record["site"]))
        else:
            rules.record(observation(record))
    return rules


@dataclass(frozen=True)
class SharedState:
    visits: tuple[Visit, ...] = ()
    loads: tuple[datetime, ...] = ()
    holds: Mapping[str, datetime] = field(default_factory=dict)
    rounds: Mapping[tuple[str, int], datetime] = field(default_factory=dict)
    rules: StopRules = field(default_factory=StopRules)
    loads_used: int = 0
    round_starts: tuple[datetime, ...] = ()

    @property
    def budget_left(self) -> int:
        return LOAD_BUDGET - self.loads_used


def replay(
    records: Sequence[Mapping[str, object]],
    window: str | None = None,
    pending: Collection[str] = (),
) -> SharedState:
    visits = settled_visits(records, pending)
    holds: dict[str, datetime] = {}
    for record in of_kind(records, Kind.HOLD):
        site, until = str(record["site"]), parse_moment(record["until"])
        holds[site] = max(holds.get(site, until), until)
    rounds: dict[tuple[str, int], datetime] = {}
    for record in of_kind(records, Kind.ROUND):
        if in_window(record, window):
            rounds.setdefault(
                (str(record["part"]), int(str(record["round"]))),
                parse_moment(record["at"]),
            )
    return SharedState(
        tuple(history_visit(record) for record in visits),
        tuple(load_moments(records, pending)),
        holds,
        rounds,
        stop_rules(records, pending),
        sum(
            max(1, int(str(record.get("loads") or 0)))
            for record in visits
            if in_window(record, window)
        ),
        tuple(parse_moment(record["at"]) for record in of_kind(records, Kind.ROUND)),
    )


def gentle_targets(approved: Iterable[Target]) -> list[Target]:
    return [
        target
        for target in approved
        if target.role in GENTLE_ROLES and not target.sentinel
    ]


def round_zero_failures(
    records: Iterable[Mapping[str, object]],
    approved: Sequence[Target],
    window: str | None = None,
) -> list[str]:
    latest: dict[tuple[str, str], Mapping[str, object]] = {}
    for record in of_kind(records, Kind.VISIT):
        if (
            in_window(record, window)
            and record.get("part") == GENTLE_PART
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
    records: Sequence[Mapping[str, object]],
    approved: Sequence[Target],
    window: str | None = None,
) -> datetime | None:
    seen: list[Mapping[str, object]] = []
    for record in sorted(
        of_kind(records, Kind.VISIT), key=lambda item: str(item["ended"])
    ):
        seen.append(record)
        if (
            in_window(record, window)
            and record.get("part") == GENTLE_PART
            and record.get("round") == GENTLE_ROUND
            and not round_zero_failures(seen, approved, window)
        ):
            return parse_moment(record["ended"])
    return None


def require_round_zero(
    records: Sequence[Mapping[str, object]],
    approved: Sequence[Target],
    target: Target,
    window: str | None = None,
) -> None:
    if target.role not in GUARDED_ROLES:
        return
    failures = round_zero_failures(records, approved, window)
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
        own = record.get("intent")
        rules = stop_rules(
            [item for item in records if item is not record],
            () if own is None else (str(own),),
            before=started,
        )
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
        f"{record['part']} {record['target']} at {record['started']} launched "
        "without recording its visit, so it counts as unknown"
        for record in orphan_intents(records)
    ]
    found += [
        f"{record['part']} {record['target']} at {record['started']} loaded a page "
        "off the list"
        for record in visits
        if record.get("outcome") == Outcome.OFF_LIST.value
    ]
    for record in visits:
        if record.get("role") not in {role.value for role in GUARDED_ROLES}:
            continue
        window = record.get("window")
        passed = round_zero_passed_at(
            records, approved, None if window is None else str(window)
        )
        if passed is None or parse_moment(record["started"]) < passed:
            found.append(
                f"{record['part']} {record['target']} at {record['started']} "
                "loaded a protected page before round 0 passed"
            )
    return found
