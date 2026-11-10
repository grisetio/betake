from __future__ import annotations

import tempfile
from collections.abc import Callable, Iterable, Mapping, Sequence
from contextlib import AbstractContextManager
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from statistics import median
from typing import Final, Protocol, Self

from benchmark.broker import IsolatedBroker
from benchmark.efficiency.usage import MacUsageReader, browser_pids, process_records
from benchmark.switch.arms import BASELINE, CANDIDATE, Arm
from benchmark.switch.client import Client, Reply
from benchmark.switch.decision import Finding
from benchmark.switch.ledger import Kind, moment, of_kind
from benchmark.switch.public import (
    Load,
    PublicRun,
    RunResult,
    WallClock,
    classify_visit,
)
from benchmark.switch.safety import (
    CONTROL_BLOCK_MESSAGE,
    Outcome,
    SafetyError,
    Stop,
    public_record,
)
from benchmark.switch.store import MEASURES_FILE, RunStore
from benchmark.switch.targets import Target
from benchmark.switch.trace import breaker_holds, read_rows, summarize
from live_web.installation import BrokerEngine

PART: Final = "D"
MEASURE: Final = "real_pages"
PAGES_PER_SESSION: Final = 10
ROUNDS: Final = 3
RATIO_MARGIN: Final = 0.10
LOAD_METRICS: Final = ("open_seconds", "read_seconds", "read_chars")
SESSION_METRICS: Final = ("tree_bytes",)
SESSION: Final = "real-pages"


def efficiency_targets(targets: Iterable[Target]) -> tuple[Target, ...]:
    return tuple(target for target in targets if target.real_page_efficiency)


def page_sequence(
    targets: Sequence[Target], pages: int = PAGES_PER_SESSION
) -> list[Target]:
    if not targets:
        return []
    return [targets[index % len(targets)] for index in range(pages)]


def round_order(round_index: int) -> tuple[BrokerEngine, BrokerEngine]:
    return (BASELINE, CANDIDATE) if round_index % 2 else (CANDIDATE, BASELINE)


class Browser(Protocol):
    def command(self, *arguments: str) -> Reply: ...

    def page_loads(self) -> Sequence[Load]: ...

    def breakers(self) -> Mapping[str, datetime]: ...

    def tree_bytes(self) -> int: ...


Opener = Callable[[Arm], AbstractContextManager[Browser]]


class BrowserSession:
    def __init__(self, arm: Arm, executable_dir: Path) -> None:
        self.arm = arm
        self._scratch = tempfile.TemporaryDirectory(prefix="lw381-real-")
        self.broker = IsolatedBroker(
            browser_dir=arm.browser_dir,
            addon_path=arm.addon_value,
            executable_dir=executable_dir,
            engine=arm.engine,
            machine_identity=arm.machine_identity,
            phishing_list=arm.phishing_list,
            broker_command=arm.broker_command(
                Path(self._scratch.name) / "handoff.json", strict=True
            ),
        )
        self.client: Client | None = None
        self.reader = MacUsageReader()
        self.executable_dir = executable_dir

    def __enter__(self) -> Self:
        self.broker.start()
        self.client = Client(
            self.executable_dir / "live-web", self.broker.agent_environment(), SESSION
        )
        return self

    def __exit__(self, *_exc: object) -> None:
        self.broker.close()
        self._scratch.cleanup()

    @property
    def data_dir(self) -> Path:
        return Path(self.broker.variables["LIVE_WEB_DATA_DIR"])

    def command(self, *arguments: str) -> Reply:
        assert self.client is not None
        return self.client(*arguments)

    def page_loads(self) -> Sequence[Load]:
        return summarize(read_rows(self.data_dir), keep_loads=True).page_loads

    def breakers(self) -> Mapping[str, datetime]:
        return breaker_holds(self.data_dir)

    def tree_bytes(self) -> int:
        pid = self.broker.pid
        if pid is None:
            return 0
        pids = browser_pids(process_records(), pid, self.arm.browser_dir)
        return self.reader.read_tree(pids).phys_footprint_bytes


def real_page_sessions(records: Iterable[Mapping[str, object]]) -> set[tuple[int, str]]:
    return {
        (int(str(record["round"])), str(record["engine"]))
        for record in of_kind(records, Kind.VISIT)
        if record.get("part") == PART
    }


@dataclass
class RealPageRun:
    store: RunStore
    targets: Sequence[Target]
    arms: Mapping[BrokerEngine, Arm]
    run: PublicRun
    progress: Callable[[str], None] = lambda _message: None

    @property
    def clock(self) -> WallClock:
        return self.run.clock

    def session(
        self, browser: Browser, engine: BrokerEngine, round_index: int
    ) -> RunResult | None:
        seen = len(browser.page_loads())
        every: list[Load] = []
        try:
            for order, target in enumerate(page_sequence(self.targets), 1):
                if self.run.held_until() is not None:
                    return RunResult.stopped("the stop rules hold every site")
                self.run.guard(target)
                launch = self.run.launch(
                    target, engine.value, round_index, 1, order=order
                )
                if launch is None:
                    continue
                started = launch.started
                opening = ("open",) if order > 1 else ("tab", "new")
                opened = browser.command(*opening, target.url)
                read = browser.command("read", "--full")
                content = read.result.get("content")
                loads = list(browser.page_loads())
                new = loads[seen:]
                seen = len(loads)
                every += new
                ended = self.clock.now()
                outcome, final = classify_visit(new, target)
                stop, _record = self.run.record_visit(
                    target=target,
                    engine=engine.value,
                    round_index=round_index,
                    started=started,
                    ended=ended,
                    loads=new,
                    outcome=outcome,
                    order=order,
                    intent=launch.intent,
                )
                self.store.append(
                    MEASURES_FILE,
                    public_record(
                        {
                            "measure": "real_page",
                            "part": PART,
                            "target": target.key,
                            "site": target.site,
                            "engine": engine.value,
                            "round": round_index,
                            "order": order,
                            "started": moment(started),
                            "ended": moment(ended),
                            "outcome": outcome.value,
                            "page_class": final.get("page_class"),
                            "vendor": final.get("vendor"),
                            "listed_vendor": target.vendor,
                            "open_seconds": round(opened.seconds, 3),
                            "read_seconds": round(read.seconds, 3),
                            "read_chars": len(content)
                            if isinstance(content, str)
                            else 0,
                            "error_codes": {
                                reply.code: 1
                                for reply in (opened, read)
                                if reply.code is not None
                            },
                        }
                    ),
                )
                if stop is Stop.END_DAY:
                    return RunResult.stopped(f"ended the day after {target.key}")
                if stop is Stop.STOP_RUN:
                    return RunResult.stopped(CONTROL_BLOCK_MESSAGE)
        finally:
            self.run.record_holds(browser.breakers(), every)
        self.store.append(
            MEASURES_FILE,
            public_record(
                {
                    "measure": MEASURE,
                    "part": PART,
                    "engine": engine.value,
                    "round": round_index,
                    "tree_bytes": browser.tree_bytes(),
                }
            ),
        )
        return None

    def __call__(self, rounds: Iterable[int], open_browser: Opener) -> RunResult:
        chosen = list(rounds)
        if any(round_index > ROUNDS for round_index in chosen):
            raise SafetyError(f"part D runs at most {ROUNDS} rounds")
        for round_index in chosen:
            for engine in round_order(round_index):
                if (round_index, engine.value) in real_page_sessions(
                    self.run.records()
                ):
                    continue
                if self.run.held_until() is not None:
                    return RunResult.stopped("the stop rules hold every site")
                self.run.open_round(round_index)
                self.progress(f"real pages round {round_index} {engine.value}")
                with open_browser(self.arms[engine]) as browser:
                    stopped = self.session(browser, engine, round_index)
                if stopped is not None:
                    self.progress(str(stopped))
                    return stopped
        return RunResult.complete("real pages complete")


def real_page_findings(records: Iterable[Mapping[str, object]]) -> list[Finding]:
    measures = list(records)
    loads = [
        record
        for record in measures
        if record.get("measure") == "real_page"
        and record.get("outcome") == Outcome.OK.value
    ]
    sessions = [record for record in measures if record.get("measure") == MEASURE]
    found = []
    for metric, group in (
        *((metric, loads) for metric in LOAD_METRICS),
        *((metric, sessions) for metric in SESSION_METRICS),
    ):
        values = [
            [
                float(str(record[metric]))
                for record in group
                if record.get("engine") == engine and record.get(metric) is not None
            ]
            for engine in (BASELINE.value, CANDIDATE.value)
        ]
        if not values[0] or not values[1]:
            continue
        before, after = median(values[0]), median(values[1])
        if before > 0 and after > before * (1 + RATIO_MARGIN):
            found.append(
                Finding(
                    f"efficiency:real:{metric}",
                    f"median {metric} {after:.3f} against {before:.3f}",
                )
            )
    return found
