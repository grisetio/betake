from __future__ import annotations

import random
from collections import defaultdict
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from pathlib import Path
from typing import Final

from benchmark.broker import IsolatedBroker
from benchmark.switch.arms import BASELINE, CANDIDATE, ENGINES, Arm
from benchmark.switch.client import Client, Reply
from benchmark.switch.decision import (
    HardSiteEvidence,
    SafetyEvidence,
    SiteDiscordance,
    VendorComparison,
)
from benchmark.switch.egress import EgressCounter, record_egress, recorded_rounds
from benchmark.switch.public import RealWallClock, WallClock, load_outcome
from benchmark.switch.safety import (
    AFTER_VISIT_GAP,
    HOURLY_LOAD_LIMIT,
    SAME_SITE_GAP,
    SAME_VENDOR_GAP,
    Outcome,
    Stop,
    StopRules,
    Visit,
    earliest_round,
    earliest_visit,
    public_record,
    vendored,
)
from benchmark.switch.stats import exact_mcnemar
from benchmark.switch.store import VISITS_FILE, RunStore
from benchmark.switch.targets import MarkerKind, Role, Target
from benchmark.switch.trace import read_rows, summarize
from live_web.installation import BrokerEngine

PANEL_ROUNDS: Final = 4
GENTLE_ROUND: Final = 0
GENTLE_ROLES: Final = frozenset({Role.CONTROL, Role.CONSENT})
GENTLE_OUTCOMES: Final = {
    Role.CONTROL: frozenset({Outcome.OK}),
    Role.CONSENT: frozenset({Outcome.OK, Outcome.CONSENT}),
}
PANEL_SEED: Final = 381
SENTINEL_ORDER: Final = 0
SCROLL_PIXELS: Final = "600"
MEDIA_ROLES: Final = frozenset({"img", "image", "figure", "video", "audio"})
MARKER_LIMIT: Final = 50
BAD_OUTCOMES: Final = frozenset(
    {Outcome.CHALLENGE, Outcome.BLOCKED, Outcome.DEGRADED, Outcome.ERROR}
)


@dataclass(frozen=True)
class PlannedVisit:
    round_index: int
    order: int
    target: Target
    engine: BrokerEngine

    @property
    def sentinel(self) -> bool:
        return self.order == SENTINEL_ORDER

    @property
    def key(self) -> tuple[int, int, str, str]:
        return (self.round_index, self.order, self.target.key, self.engine.value)


@dataclass(frozen=True)
class VisitResult:
    outcome: Outcome
    page_class: str | None = None
    challenge_outcome: str | None = None
    vendor: str | None = None
    match: bool | None = None
    open_seconds: float | None = None
    refs: int | None = None
    named_controls: int | None = None
    media: int | None = None
    error_codes: tuple[str, ...] = ()


def gentle(target: Target) -> bool:
    return target.role in GENTLE_ROLES and not target.sentinel


def _paired(
    round_index: int, targets: Sequence[Target], seed: int
) -> list[PlannedVisit]:
    first, second = ENGINES if round_index % 2 == 0 else tuple(reversed(ENGINES))
    order = list(targets)
    random.Random(f"{seed}:{round_index}").shuffle(order)
    visits = []
    for index, target in enumerate(order, start=1):
        pair = (first, second) if index % 2 else (second, first)
        visits += [PlannedVisit(round_index, index, target, engine) for engine in pair]
    return visits


def panel_rounds(
    targets: Sequence[Target], rounds: int = PANEL_ROUNDS, seed: int = PANEL_SEED
) -> list[list[PlannedVisit]]:
    sentinel = next((target for target in targets if target.sentinel), None)
    planned = [_paired(GENTLE_ROUND, [t for t in targets if gentle(t)], seed)]
    for round_index in range(GENTLE_ROUND + 1, rounds + 1):
        visits = _paired(round_index, targets, seed)
        if sentinel is not None:
            opener = ENGINES[round_index % 2]
            visits.insert(
                0, PlannedVisit(round_index, SENTINEL_ORDER, sentinel, opener)
            )
        planned.append(visits)
    return planned


def gentle_failures(
    records: Iterable[Mapping[str, object]], targets: Sequence[Target]
) -> list[str]:
    latest: dict[tuple[str, str], Mapping[str, object]] = {}
    for record in records:
        if record.get("part") == "B" and record.get("round") == GENTLE_ROUND:
            latest[(str(record["target"]), str(record["engine"]))] = record
    failures = []
    for target in targets:
        if not gentle(target):
            continue
        for engine in ENGINES:
            record = latest.get((target.key, engine.value))
            if record is None:
                failures.append(f"{target.key} on {engine.value}: not visited")
                continue
            outcome = Outcome(str(record["outcome"]))
            if outcome not in GENTLE_OUTCOMES[target.role]:
                failures.append(f"{target.key} on {engine.value}: {outcome.value}")
            elif record.get("match") is False:
                failures.append(f"{target.key} on {engine.value}: marker not found")
    return failures


def _load_for(
    loads: Sequence[Mapping[str, str | None]], site: str | None
) -> Mapping[str, str | None] | None:
    chosen = [load for load in loads if site is None or load.get("site") == site]
    return chosen[-1] if chosen else None


def classify(
    loads: Sequence[Mapping[str, str | None]],
    site: str | None,
    match: bool | None,
) -> tuple[Outcome, Mapping[str, str | None]]:
    load = _load_for(loads, site)
    if load is None:
        return Outcome.ERROR, {}
    outcome = load_outcome(load.get("page_class"), load.get("challenge_outcome"))
    if outcome is Outcome.OK and match is False:
        return Outcome.DEGRADED, load
    return outcome, load


def ref_counts(reply: Reply) -> tuple[int, int, int]:
    refs = reply.result.get("refs")
    if not isinstance(refs, Mapping):
        return 0, 0, 0
    described = [value for value in refs.values() if isinstance(value, Mapping)]
    named = sum(1 for value in described if value.get("name"))
    media = sum(1 for value in described if value.get("role") in MEDIA_ROLES)
    return len(refs), named, media


def marker_matches(target: Target, client: Client, tab: str) -> bool | None:
    marker = target.marker
    if marker is None:
        return None
    if marker.kind is MarkerKind.ROLE_COUNT:
        reply = client(
            "find",
            "role",
            marker.value,
            "--limit",
            str(max(marker.minimum, MARKER_LIMIT)),
            "--tab",
            tab,
        )
        matches = reply.result.get("matches")
        return isinstance(matches, list) and len(matches) >= marker.minimum
    reply = client("data", "--find", f"^{marker.value}$", "--tab", tab)
    return reply.ok


def visit_page(
    target: Target, arm: Arm, executable_dir: Path, strict: bool = True
) -> VisitResult:
    broker = IsolatedBroker(
        browser_dir=arm.browser_dir,
        addon_path=arm.addon_value,
        executable_dir=executable_dir,
        engine=arm.engine,
        machine_identity=arm.machine_identity,
        phishing_list=arm.phishing_list,
        broker_command=arm.broker_command(strict=strict),
    )
    try:
        broker.start()
        client = Client(
            executable_dir / "live-web", broker.agent_environment(), "panel"
        )
        opened = client("tab", "new", target.url)
        tab = str(opened.result.get("tab_id", ""))
        match = None
        counts = (None, None, None)
        if opened.ok:
            client("scroll", "down", SCROLL_PIXELS, "--tab", tab)
            match = marker_matches(target, client, tab)
            counts = ref_counts(client("snapshot", "-i", "--tab", tab))
        loads = summarize(
            read_rows(Path(broker.variables["LIVE_WEB_DATA_DIR"])), keep_loads=True
        ).page_loads
        outcome, load = classify(loads, target.site, match)
        return VisitResult(
            outcome=outcome,
            page_class=load.get("page_class"),
            challenge_outcome=load.get("challenge_outcome"),
            vendor=load.get("vendor"),
            match=match,
            open_seconds=round(opened.seconds, 3),
            refs=counts[0],
            named_controls=counts[1],
            media=counts[2],
            error_codes=tuple(
                sorted({reply.code for reply in client.replies if reply.code})
            ),
        )
    finally:
        broker.close()


def visit_record(
    visit: PlannedVisit, result: VisitResult, at: datetime, stop: Stop
) -> dict[str, object]:
    return public_record(
        {
            "part": "B",
            "target": visit.target.key,
            "site": visit.target.site or visit.target.key,
            "engine": visit.engine.value,
            "round": visit.round_index,
            "order": visit.order,
            "at": at.isoformat(timespec="seconds"),
            "outcome": result.outcome.value,
            "page_class": result.page_class,
            "challenge_outcome": result.challenge_outcome,
            "vendor": result.vendor or visit.target.vendor,
            "match": result.match,
            "open_seconds": result.open_seconds,
            "refs": result.refs,
            "named_controls": result.named_controls,
            "media": result.media,
            "error_codes": list(result.error_codes),
            "stop": stop.value,
        }
    )


@dataclass
class Panel:
    plan: Sequence[Sequence[PlannedVisit]]
    store: RunStore
    visitor: Callable[[PlannedVisit], VisitResult]
    egress: EgressCounter
    clock: WallClock = field(default_factory=RealWallClock)
    rules: StopRules = field(default_factory=StopRules)
    history: list[Visit] = field(default_factory=list)
    rounds_started: dict[int, datetime] = field(default_factory=dict)
    done: set[tuple[int, int, str, str]] = field(default_factory=set)
    vendors: dict[str, str] = field(default_factory=dict)

    def __post_init__(self) -> None:
        self.vendors = {
            visit.target.key: visit.target.vendor
            for visits in self.plan
            for visit in visits
        }
        for record in self.store.records(VISITS_FILE):
            if record.get("part") != "B":
                continue
            self._remember(record)

    def _remember(self, record: Mapping[str, object]) -> None:
        at = datetime.fromisoformat(str(record["at"]))
        key = str(record["target"])
        round_index = int(str(record["round"]))
        self.history.append(
            Visit(at, str(record["site"]), self.vendors.get(key, ""), round_index)
        )
        self.rounds_started.setdefault(round_index, at)
        self.done.add(
            (round_index, int(str(record["order"])), key, str(record["engine"]))
        )
        target = next(
            (
                visit.target
                for visits in self.plan
                for visit in visits
                if visit.target.key == key
            ),
            None,
        )
        if target is None:
            return
        outcome = Outcome(str(record["outcome"]))
        if int(str(record["order"])) == SENTINEL_ORDER:
            self.rules.sentinel(outcome, at)
        else:
            self.rules.record(target, round_index, outcome, at)

    def wait_until(self, moment: datetime) -> None:
        delay = (moment - self.clock.now()).total_seconds()
        if delay > 0:
            self.clock.sleep(delay)

    def visit(self, planned: PlannedVisit) -> tuple[VisitResult, Stop]:
        target = planned.target
        self.wait_until(
            earliest_visit(
                self.history, target.site or target.key, target.vendor, self.clock.now()
            )
        )
        at = self.clock.now()
        result = self.visitor(planned)
        stop = (
            Stop.CONTINUE
            if planned.sentinel
            else self.rules.record(target, planned.round_index, result.outcome, at)
        )
        record = visit_record(planned, result, at, stop)
        self.store.append(VISITS_FILE, record)
        self.history.append(
            Visit(at, target.site or target.key, target.vendor, planned.round_index)
        )
        self.rounds_started.setdefault(planned.round_index, at)
        self.done.add(planned.key)
        return result, stop

    def open_round(self, sentinel: PlannedVisit | None) -> bool:
        if sentinel is None:
            return True
        attempt = sentinel
        while True:
            result, _stop = self.visit(attempt)
            wait = self.rules.sentinel(result.outcome, self.clock.now())
            if wait is None:
                return False
            if wait == timedelta(0):
                return True
            self.clock.sleep(wait.total_seconds())
            attempt = PlannedVisit(
                attempt.round_index, SENTINEL_ORDER, attempt.target, attempt.engine
            )

    def targets(self) -> list[Target]:
        found: dict[str, Target] = {}
        for visits in self.plan:
            for visit in visits:
                found.setdefault(visit.target.key, visit.target)
        return list(found.values())

    def run(self) -> str:
        for visits in self.plan:
            remaining = [
                visit
                for visit in visits
                if not visit.sentinel and visit.key not in self.done
            ]
            if not remaining:
                continue
            round_index = visits[0].round_index
            if round_index != GENTLE_ROUND:
                failures = gentle_failures(
                    self.store.records(VISITS_FILE), self.targets()
                )
                if failures:
                    return (
                        "refused: protected targets wait until round 0 passes on "
                        "both engines; " + "; ".join(failures)
                    )
            if round_index not in self.rounds_started:
                self.wait_until(
                    earliest_round(list(self.rounds_started.values()), self.clock.now())
                )
            if self.rules.held(self.clock.now()):
                return "stopped: the stop rules hold this run"
            if round_index not in recorded_rounds(self.store, "B"):
                now = self.clock.now()
                record_egress(self.store, "B", round_index, now, self.egress(now))
            sentinel = next((visit for visit in visits if visit.sentinel), None)
            if not self.open_round(sentinel):
                return "ended the day: the sentinel stayed challenged"
            for visit in remaining:
                if self.rules.held(self.clock.now()):
                    return "stopped: the stop rules hold this run"
                if not self.rules.available(visit.target, self.clock.now()):
                    continue
                _result, stop = self.visit(visit)
                if stop is Stop.END_DAY:
                    return "ended the day: the stop rules apply"
                if stop is Stop.STOP_RUN:
                    return "stopped for 48 hours: a control site blocked; tell the user"
        return "panel complete"


def pacing_violations(
    records: Iterable[Mapping[str, object]], vendors: Mapping[str, str]
) -> list[str]:
    visits = sorted(
        (
            datetime.fromisoformat(str(record["at"])),
            str(record["site"]) or str(record["target"]),
            vendors.get(str(record["target"]), ""),
        )
        for record in records
        if record.get("part") in ("B", "C", "D")
    )
    found = []
    for index, (at, site, vendor) in enumerate(visits):
        earlier = visits[:index]
        if earlier and at - earlier[-1][0] < AFTER_VISIT_GAP:
            found.append(
                f"visit {index} came under {AFTER_VISIT_GAP.seconds} s after the last"
            )
        if any(
            site == other and at - when < SAME_SITE_GAP for when, other, _v in earlier
        ):
            found.append(
                f"visit {index} repeated a site within {SAME_SITE_GAP.seconds} s"
            )
        if vendored(vendor) and any(
            vendor == other and at - when < SAME_VENDOR_GAP
            for when, _s, other in earlier
        ):
            found.append(
                f"visit {index} repeated a vendor within {SAME_VENDOR_GAP.seconds} s"
            )
        window = [
            when for when, _s, _v in visits if at - timedelta(hours=1) < when <= at
        ]
        if len(window) > HOURLY_LOAD_LIMIT:
            found.append(f"visit {index} exceeded {HOURLY_LOAD_LIMIT} loads an hour")
    return found


def safety_evidence(
    records: Iterable[Mapping[str, object]], vendors: Mapping[str, str]
) -> SafetyEvidence:
    return SafetyEvidence(tuple(pacing_violations(records, vendors)))


def _scored(
    records: Iterable[Mapping[str, object]],
) -> dict[tuple[int, str], dict[str, Outcome]]:
    paired: dict[tuple[int, str], dict[str, Outcome]] = defaultdict(dict)
    for record in records:
        if record.get("part") != "B" or int(str(record["order"])) == SENTINEL_ORDER:
            continue
        paired[(int(str(record["round"])), str(record["target"]))][
            str(record["engine"])
        ] = Outcome(str(record["outcome"]))
    return paired


def _bad(outcome: Outcome, other: Outcome | None) -> bool:
    if outcome is Outcome.DEGRADED and other is Outcome.DEGRADED:
        return False
    return outcome in BAD_OUTCOMES


def hard_site_evidence(
    records: Iterable[Mapping[str, object]], targets: Sequence[Target]
) -> HardSiteEvidence | None:
    paired = _scored(records)
    if not paired:
        return None
    by_key = {target.key: target for target in targets}
    vendor_pairs: dict[str, list[tuple[bool, bool]]] = defaultdict(list)
    vendor_sites: dict[str, set[str]] = defaultdict(set)
    site_counts: dict[str, list[int]] = defaultdict(lambda: [0, 0, 0, 0])
    for (_round, key), engines in paired.items():
        first, second = engines.get(BASELINE.value), engines.get(CANDIDATE.value)
        if first is None or second is None or key not in by_key:
            continue
        target = by_key[key]
        bad = (_bad(first, second), _bad(second, first))
        vendor_pairs[target.vendor].append(bad)
        vendor_sites[target.vendor].add(key)
        counts = site_counts[target.site or key]
        counts[0] += not bad[0]
        counts[1] += 1
        counts[2] += not bad[1]
        counts[3] += 1
    vendors = tuple(
        VendorComparison(
            vendor,
            len(vendor_sites[vendor]),
            sum(1 for pair in pairs if pair[0]),
            sum(1 for pair in pairs if pair[1]),
            exact_mcnemar(
                sum(1 for pair in pairs if pair[0] and not pair[1]),
                sum(1 for pair in pairs if pair[1] and not pair[0]),
            ),
        )
        for vendor, pairs in sorted(vendor_pairs.items())
    )
    discordant = tuple(
        SiteDiscordance(site, (counts[0], counts[1]), (counts[2], counts[3]))
        for site, counts in sorted(site_counts.items())
        if counts[0] * counts[3] != counts[2] * counts[1]
    )
    return HardSiteEvidence(vendors, discordant)
