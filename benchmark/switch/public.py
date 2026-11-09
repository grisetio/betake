from __future__ import annotations

import time
import uuid
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from enum import StrEnum
from typing import Final, Protocol

from benchmark.switch.ledger import (
    Kind,
    PublicLedger,
    SharedState,
    in_window,
    moment,
    of_kind,
    parse_moment,
    replay,
    require_budget,
    require_round_zero,
)
from benchmark.switch.safety import (
    SITE_TEXT,
    Observation,
    Outcome,
    SafetyError,
    Stop,
    earliest_round,
    earliest_visit,
    vendored,
)
from benchmark.switch.targets import Target
from live_web.page_classifier import (
    LOOPBACK_SITE,
    PRIVATE_SITE,
    ChallengeOutcome,
    PageClass,
)
from live_web.registry import (
    ACCOUNT_SITE_PACING,
    ACCOUNT_TIER_SITES,
    DEFAULT_SITE_PACING,
)

UNRESOLVED_CLASSES: Final = frozenset(
    {PageClass.CHALLENGE.value, PageClass.VERIFICATION.value}
)
SPECIAL_SITES: Final = {LOOPBACK_SITE: "loopback", PRIVATE_SITE: "private"}
UNLISTED_SITE: Final = "unlisted"
UNPACED: Final = frozenset(SPECIAL_SITES.values()) | {UNLISTED_SITE}

Load = Mapping[str, str | None]


class Status(StrEnum):
    COMPLETE = "complete"
    REFUSED = "refused"
    STOPPED = "stopped"


EXIT_CODES: Final = {Status.COMPLETE: 0, Status.REFUSED: 2, Status.STOPPED: 3}


@dataclass(frozen=True)
class RunResult:
    status: Status
    message: str

    @classmethod
    def complete(cls, message: str) -> RunResult:
        return cls(Status.COMPLETE, message)

    @classmethod
    def refused(cls, message: str) -> RunResult:
        return cls(Status.REFUSED, message)

    @classmethod
    def stopped(cls, message: str) -> RunResult:
        return cls(Status.STOPPED, message)

    @property
    def exit_code(self) -> int:
        return EXIT_CODES[self.status]

    def __str__(self) -> str:
        return f"{self.status.value}: {self.message}"


class WallClock(Protocol):
    def now(self) -> datetime: ...

    def sleep(self, seconds: float) -> None: ...


class RealWallClock:
    def now(self) -> datetime:
        return datetime.now(UTC)

    def sleep(self, seconds: float) -> None:
        time.sleep(max(0.0, seconds))


def load_outcome(page_class: str | None, challenge_outcome: str | None) -> Outcome:
    if page_class == PageClass.BLOCKED.value:
        return Outcome.BLOCKED
    if page_class in UNRESOLVED_CLASSES:
        if challenge_outcome == ChallengeOutcome.CLEARED_AUTOMATICALLY.value:
            return Outcome.OK
        return Outcome.CHALLENGE
    if page_class == PageClass.ERROR.value:
        return Outcome.ERROR
    if page_class == PageClass.OK.value:
        return Outcome.OK
    return Outcome.UNKNOWN


def public_site(site: str | None) -> str:
    if site in SPECIAL_SITES:
        return SPECIAL_SITES[site]
    if site is None or SITE_TEXT.fullmatch(site) is None:
        return UNLISTED_SITE
    return site


def off_list(load: Load, target: Target) -> bool:
    vendor = load.get("vendor")
    return load.get("site") != target.site or (
        vendored(vendor) and vendor != target.vendor
    )


def load_verdict(load: Load, target: Target) -> Outcome:
    if off_list(load, target):
        return Outcome.OFF_LIST
    return load_outcome(load.get("page_class"), load.get("challenge_outcome"))


def classify_visit(
    loads: Sequence[Load], target: Target, match: bool | None = None
) -> tuple[Outcome, Load]:
    if not loads:
        return Outcome.UNKNOWN, {}
    final = loads[-1]
    if any(off_list(load, target) for load in loads):
        return Outcome.OFF_LIST, final
    outcome = load_outcome(final.get("page_class"), final.get("challenge_outcome"))
    if outcome is Outcome.OK and match is False:
        return Outcome.DEGRADED, final
    return outcome, final


def pacer_holds(loads: Sequence[Load]) -> dict[str, datetime]:
    holds: dict[str, datetime] = {}
    for load in loads:
        site, at = public_site(load.get("site")), load.get("at")
        if site in UNPACED or at is None:
            continue
        pacing = (
            ACCOUNT_SITE_PACING if site in ACCOUNT_TIER_SITES else DEFAULT_SITE_PACING
        )
        until = parse_moment(at) + timedelta(seconds=pacing.min_gap_seconds)
        holds[site] = max(holds.get(site, until), until)
    return holds


def load_moment(load: Load, fallback: datetime) -> datetime:
    at = load.get("at")
    return fallback if at is None else parse_moment(at)


@dataclass(frozen=True)
class Launch:
    started: datetime
    intent: str


def sentinel_passed(
    records: Sequence[Mapping[str, object]], window: str | None
) -> bool:
    return any(
        record.get("sentinel") is True
        and record.get("outcome") == Outcome.OK.value
        and in_window(record, window)
        for record in of_kind(records, Kind.VISIT)
    )


@dataclass
class PublicRun:
    ledger: PublicLedger
    approved: Sequence[Target]
    part: str
    clock: WallClock
    window: str | None = None
    pending: set[str] = field(default_factory=set)

    def records(self) -> list[dict[str, object]]:
        return self.ledger.records()

    def state(self) -> SharedState:
        return replay(self.records(), self.window, self.pending)

    def guard(self, target: Target, loads: int = 1) -> None:
        records = self.records()
        require_round_zero(records, self.approved, target, self.window)
        require_budget(replay(records, self.window, self.pending), loads)

    def require_sentinel_pass(self) -> None:
        if not sentinel_passed(self.records(), self.window):
            raise SafetyError(
                f"part {self.part} waits until the sentinel passes in this run window"
            )

    def acknowledge(self, site: str) -> None:
        self.ledger.append(
            Kind.ACKNOWLEDGE,
            {"site": site, "at": moment(self.clock.now()), "window": self.window},
        )

    def held_until(self) -> datetime | None:
        return self.state().rules.held_until(self.clock.now())

    def available(self, target: Target) -> bool:
        return self.state().rules.available(str(target.site), self.clock.now())

    def earliest(self, target: Target) -> datetime:
        state = self.state()
        return earliest_visit(
            state.visits,
            state.loads,
            str(target.site),
            target.vendor,
            self.clock.now(),
            state.holds,
        )

    def wait_until(self, moment_: datetime) -> datetime:
        delay = (moment_ - self.clock.now()).total_seconds()
        if delay > 0:
            self.clock.sleep(delay)
        return self.clock.now()

    def slot(self, target: Target) -> datetime | None:
        if not self.available(target):
            return None
        started = self.wait_until(self.earliest(target))
        return started if self.available(target) else None

    def round_started(self, round_index: int) -> bool:
        return (self.part, round_index) in self.state().rounds

    def open_round(self, round_index: int) -> datetime:
        state = self.state()
        started = state.rounds.get((self.part, round_index))
        if started is not None:
            return started
        at = self.wait_until(earliest_round(state.round_starts, self.clock.now()))
        self.ledger.append(
            Kind.ROUND,
            {
                "part": self.part,
                "round": round_index,
                "at": moment(at),
                "window": self.window,
            },
        )
        return at

    def launch(
        self,
        target: Target,
        engine: str,
        round_index: int,
        reserved: int,
        *,
        sentinel: bool = False,
        order: int | None = None,
        harness: str | None = None,
    ) -> Launch | None:
        started = self.slot(target)
        if started is None:
            return None
        intent = uuid.uuid4().hex
        self.ledger.append(
            Kind.INTENT,
            {
                "part": self.part,
                "target": target.key,
                "site": str(target.site),
                "role": target.role.value,
                "listed_vendor": target.vendor,
                "engine": engine,
                "round": round_index,
                "order": order,
                "started": moment(started),
                "reserved": reserved,
                "sentinel": sentinel,
                "harness": harness,
                "window": self.window,
                "intent": intent,
            },
        )
        self.pending.add(intent)
        return Launch(started, intent)

    def record_visit(
        self,
        *,
        target: Target,
        engine: str,
        round_index: int,
        started: datetime,
        ended: datetime,
        loads: Sequence[Load],
        outcome: Outcome,
        sentinel: bool = False,
        order: int | None = None,
        harness: str | None = None,
        match: bool | None = None,
        intent: str | None = None,
    ) -> tuple[Stop, dict[str, object]]:
        rules = self.state().rules
        for load in loads:
            self.ledger.append(
                Kind.LOAD,
                {
                    "part": self.part,
                    "target": target.key,
                    "engine": engine,
                    "round": round_index,
                    "at": moment(load_moment(load, ended)),
                    "site": public_site(load.get("site")),
                    "vendor": load.get("vendor"),
                    "page_class": load.get("page_class"),
                    "challenge_outcome": load.get("challenge_outcome"),
                    "outcome": load_verdict(load, target).value,
                    "window": self.window,
                },
            )
        vendor = loads[-1].get("vendor") if loads else None
        site = str(target.site)
        stop = rules.record(
            Observation(
                self.part,
                round_index,
                site,
                target.role,
                outcome,
                vendor,
                ended,
                sentinel,
            )
        )
        record = self.ledger.append(
            Kind.VISIT,
            {
                "part": self.part,
                "target": target.key,
                "site": site,
                "role": target.role.value,
                "listed_vendor": target.vendor,
                "vendor": vendor,
                "engine": engine,
                "round": round_index,
                "order": order,
                "started": moment(started),
                "ended": moment(ended),
                "outcome": outcome.value,
                "sentinel": sentinel,
                "loads": len(loads),
                "stop": stop.value,
                "harness": harness,
                "match": match,
                "window": self.window,
                "intent": intent,
            },
        )
        if intent is not None:
            self.pending.discard(intent)
        return stop, record

    def record_holds(
        self, breakers: Mapping[str, datetime], loads: Sequence[Load]
    ) -> None:
        now = self.clock.now()
        holds = [(site, until, "pacer") for site, until in pacer_holds(loads).items()]
        holds += [
            (public_site(site), until, "breaker") for site, until in breakers.items()
        ]
        for site, until, reason in holds:
            if until > now:
                self.ledger.append(
                    Kind.HOLD,
                    {
                        "part": self.part,
                        "site": site,
                        "at": moment(now),
                        "until": moment(until),
                        "reason": reason,
                    },
                )
