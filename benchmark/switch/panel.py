from __future__ import annotations

import random
from collections import defaultdict
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime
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
from benchmark.switch.ledger import (
    GENTLE_PART,
    GENTLE_ROUND,
    Kind,
    gentle_targets,
    in_window,
    ledger_violations,
    moment,
    of_kind,
    parse_moment,
    round_zero_failures,
)
from benchmark.switch.public import (
    Load,
    PublicRun,
    RunResult,
    WallClock,
    classify_visit,
)
from benchmark.switch.safety import (
    CONTROL_BLOCK_MESSAGE,
    SENTINEL_WAIT,
    Outcome,
    SafetyError,
    Stop,
    public_record,
)
from benchmark.switch.stats import exact_mcnemar
from benchmark.switch.store import VISITS_FILE, RunStore
from benchmark.switch.targets import MarkerKind, Target
from benchmark.switch.trace import breaker_holds, read_rows, summarize
from live_web.installation import BrokerEngine

PANEL_ROUNDS: Final = 4
PANEL_SEED: Final = 381
SENTINEL_ORDER: Final = 0
SCROLL_PIXELS: Final = "600"
MEDIA_ROLES: Final = frozenset({"img", "image", "figure", "video", "audio"})
MARKER_LIMIT: Final = 50
PART: Final = GENTLE_PART
BAD_OUTCOMES: Final = frozenset(
    {
        Outcome.CHALLENGE,
        Outcome.BLOCKED,
        Outcome.DEGRADED,
        Outcome.ERROR,
        Outcome.UNKNOWN,
        Outcome.OFF_LIST,
    }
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
    loads: tuple[Load, ...] = ()
    breakers: Mapping[str, datetime] = field(default_factory=dict)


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
    targets: Sequence[Target],
    approved: Sequence[Target],
    rounds: int = PANEL_ROUNDS,
    seed: int = PANEL_SEED,
) -> list[list[PlannedVisit]]:
    if rounds > PANEL_ROUNDS:
        raise SafetyError(f"the panel runs at most {PANEL_ROUNDS} rounds after round 0")
    sentinel = next((target for target in approved if target.sentinel), None)
    chosen = [target for target in targets if not target.sentinel]
    planned = [_paired(GENTLE_ROUND, gentle_targets(approved), seed)]
    for round_index in range(GENTLE_ROUND + 1, rounds + 1):
        visits = _paired(round_index, chosen, seed)
        if sentinel is not None:
            opener = ENGINES[round_index % 2]
            visits.insert(
                0, PlannedVisit(round_index, SENTINEL_ORDER, sentinel, opener)
            )
        planned.append(visits)
    return planned


def classify(
    loads: Sequence[Load], target: Target, match: bool | None
) -> tuple[Outcome, Load]:
    return classify_visit(loads, target, match)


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
        data_dir = Path(broker.variables["LIVE_WEB_DATA_DIR"])
        loads = summarize(read_rows(data_dir), keep_loads=True).page_loads
        breakers = breaker_holds(data_dir)
        outcome, load = classify(loads, target, match)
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
            loads=tuple(loads),
            breakers=breakers,
        )
    finally:
        broker.close()


def visit_record(
    visit: PlannedVisit,
    result: VisitResult,
    started: datetime,
    ended: datetime,
    stop: Stop,
) -> dict[str, object]:
    return public_record(
        {
            "part": PART,
            "target": visit.target.key,
            "site": visit.target.site,
            "engine": visit.engine.value,
            "round": visit.round_index,
            "order": visit.order,
            "started": moment(started),
            "ended": moment(ended),
            "outcome": result.outcome.value,
            "page_class": result.page_class,
            "challenge_outcome": result.challenge_outcome,
            "vendor": result.vendor,
            "listed_vendor": visit.target.vendor,
            "match": result.match,
            "open_seconds": result.open_seconds,
            "refs": result.refs,
            "named_controls": result.named_controls,
            "media": result.media,
            "error_codes": list(result.error_codes),
            "sentinel": visit.sentinel,
            "stop": stop.value,
        }
    )


def panel_visits(records: Iterable[Mapping[str, object]]) -> list[Mapping[str, object]]:
    return [
        record for record in of_kind(records, Kind.VISIT) if record.get("part") == PART
    ]


@dataclass
class Panel:
    plan: Sequence[Sequence[PlannedVisit]]
    run: PublicRun
    store: RunStore
    visitor: Callable[[PlannedVisit], VisitResult]
    egress: EgressCounter

    @property
    def clock(self) -> WallClock:
        return self.run.clock

    def done(self) -> set[tuple[int, int, str, str]]:
        return {
            (
                int(str(record["round"])),
                int(str(record["order"])),
                str(record["target"]),
                str(record["engine"]),
            )
            for record in panel_visits(self.run.records())
            if not record.get("sentinel")
        }

    def visit(self, planned: PlannedVisit) -> tuple[VisitResult, Stop] | None:
        target = planned.target
        self.run.guard(target)
        launch = self.run.launch(
            target,
            planned.engine.value,
            planned.round_index,
            1,
            sentinel=planned.sentinel,
            order=planned.order,
        )
        if launch is None:
            return None
        started = launch.started
        result = self.visitor(planned)
        ended = self.clock.now()
        stop, _record = self.run.record_visit(
            target=target,
            engine=planned.engine.value,
            round_index=planned.round_index,
            started=started,
            ended=ended,
            loads=result.loads,
            outcome=result.outcome,
            sentinel=planned.sentinel,
            order=planned.order,
            match=result.match,
            intent=launch.intent,
        )
        self.run.record_holds(result.breakers, result.loads)
        self.store.append(
            VISITS_FILE, visit_record(planned, result, started, ended, stop)
        )
        return result, stop

    def sentinel_records(self, round_index: int) -> list[Mapping[str, object]]:
        return [
            record
            for record in panel_visits(self.run.records())
            if record.get("sentinel")
            and record.get("round") == round_index
            and in_window(record, self.run.window)
        ]

    def open_round(self, sentinel: PlannedVisit | None) -> Stop:
        if sentinel is None:
            return Stop.CONTINUE
        while True:
            earlier = self.sentinel_records(sentinel.round_index)
            if any(record.get("outcome") == Outcome.OK.value for record in earlier):
                return Stop.CONTINUE
            challenged = [
                parse_moment(record["ended"])
                for record in earlier
                if record.get("stop") == Stop.SENTINEL_WAIT.value
            ]
            if challenged:
                self.run.wait_until(max(challenged) + SENTINEL_WAIT)
            if self.run.held_until() is not None:
                return Stop.END_DAY
            visited = self.visit(sentinel)
            if visited is None:
                return Stop.END_DAY
            result, stop = visited
            if stop is Stop.SENTINEL_WAIT:
                continue
            if result.outcome is Outcome.OK:
                return Stop.CONTINUE
            return Stop.END_DAY if stop is Stop.CONTINUE else stop

    def targets(self) -> list[Target]:
        found: dict[str, Target] = {}
        for visits in self.plan:
            for visit in visits:
                found.setdefault(visit.target.key, visit.target)
        return list(found.values())

    def run_panel(self) -> RunResult:
        for visits in self.plan:
            done = self.done()
            remaining = [
                visit
                for visit in visits
                if not visit.sentinel and visit.key not in done
            ]
            if not remaining:
                continue
            round_index = visits[0].round_index
            if round_index != GENTLE_ROUND:
                failures = round_zero_failures(
                    self.run.records(), self.run.approved, self.run.window
                )
                if failures:
                    return RunResult.refused(
                        "protected targets wait until round 0 passes on both "
                        "engines; " + "; ".join(failures)
                    )
            if self.run.held_until() is not None:
                return RunResult.stopped("the stop rules hold every site")
            self.run.open_round(round_index)
            if round_index not in recorded_rounds(self.store, PART):
                now = self.clock.now()
                record_egress(self.store, PART, round_index, now, self.egress(now))
            sentinel = next((visit for visit in visits if visit.sentinel), None)
            opened = self.open_round(sentinel)
            if opened is not Stop.CONTINUE:
                return RunResult.stopped(
                    f"the sentinel closed the round: {opened.value}"
                )
            for visit in remaining:
                if self.run.held_until() is not None:
                    return RunResult.stopped("the stop rules hold every site")
                if not self.run.available(visit.target):
                    continue
                visited = self.visit(visit)
                if visited is None:
                    continue
                _result, stop = visited
                if stop is Stop.END_DAY:
                    return RunResult.stopped("ended the day: the stop rules apply")
                if stop is Stop.STOP_RUN:
                    return RunResult.stopped(CONTROL_BLOCK_MESSAGE)
        return RunResult.complete("panel complete")


def safety_evidence(
    records: Sequence[Mapping[str, object]], approved: Sequence[Target]
) -> SafetyEvidence:
    return SafetyEvidence(tuple(ledger_violations(records, approved)))


def _scored(
    records: Iterable[Mapping[str, object]],
) -> dict[tuple[int, str], dict[str, Outcome]]:
    paired: dict[tuple[int, str], dict[str, Outcome]] = defaultdict(dict)
    for record in panel_visits(records):
        if record.get("sentinel"):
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
