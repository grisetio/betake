from __future__ import annotations

import tempfile
from collections.abc import Callable, Iterable, Mapping, Sequence
from contextlib import AbstractContextManager
from dataclasses import dataclass
from pathlib import Path
from statistics import median
from typing import Final, Protocol, Self

from benchmark.broker import IsolatedBroker
from benchmark.efficiency.usage import MacUsageReader, browser_pids, process_records
from benchmark.switch.arms import BASELINE, CANDIDATE, Arm
from benchmark.switch.broker_main import broker_command
from benchmark.switch.client import Client, Reply
from benchmark.switch.decision import Finding
from benchmark.switch.public import (
    WallClock,
    load_outcome,
    pacing_history,
    record_load,
    replay_rules,
    wait_for_slot,
)
from benchmark.switch.safety import Outcome, Stop, StopRules, public_record
from benchmark.switch.store import MEASURES_FILE, RunStore
from benchmark.switch.targets import Target
from benchmark.switch.trace import read_rows, summarize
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

    def page_loads(self) -> Sequence[Mapping[str, str | None]]: ...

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
            broker_command=broker_command(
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

    def command(self, *arguments: str) -> Reply:
        assert self.client is not None
        return self.client(*arguments)

    def page_loads(self) -> Sequence[Mapping[str, str | None]]:
        return summarize(
            read_rows(Path(self.broker.variables["LIVE_WEB_DATA_DIR"])),
            keep_loads=True,
        ).page_loads

    def tree_bytes(self) -> int:
        pid = self.broker.pid
        if pid is None:
            return 0
        pids = browser_pids(process_records(), pid, self.arm.browser_dir)
        return self.reader.read_tree(pids).phys_footprint_bytes


@dataclass
class RealPageRun:
    store: RunStore
    targets: Sequence[Target]
    arms: Mapping[BrokerEngine, Arm]
    clock: WallClock
    progress: Callable[[str], None] = lambda _message: None

    def session(
        self, browser: Browser, engine: BrokerEngine, round_index: int, rules: StopRules
    ) -> Stop:
        history = pacing_history(self.store)
        seen = len(browser.page_loads())
        for order, target in enumerate(page_sequence(self.targets), 1):
            if not rules.available(target, self.clock.now()):
                continue
            at = wait_for_slot(history, target, self.clock)
            opening = ("open",) if order > 1 else ("tab", "new")
            opened = browser.command(*opening, target.url)
            read = browser.command("read", "--full")
            content = read.result.get("content")
            loads = browser.page_loads()
            load = loads[-1] if len(loads) > seen else None
            seen = len(loads)
            record_load(
                self.store,
                history,
                part=PART,
                target=target,
                engine=engine.value,
                round_index=round_index,
                at=at,
                load=load,
            )
            outcome = (
                load_outcome(load.get("page_class"), load.get("challenge_outcome"))
                if load
                else Outcome.ERROR
                if not opened.ok
                else Outcome.OK
            )
            self.store.append(
                MEASURES_FILE,
                public_record(
                    {
                        "part": PART,
                        "target": target.key,
                        "site": target.site,
                        "engine": engine.value,
                        "round": round_index,
                        "order": order,
                        "at": at.isoformat(timespec="seconds"),
                        "outcome": outcome.value,
                        "page_class": (load or {}).get("page_class"),
                        "vendor": (load or {}).get("vendor") or target.vendor,
                        "open_seconds": round(opened.seconds, 3),
                        "read_seconds": round(read.seconds, 3),
                        "read_chars": len(content) if isinstance(content, str) else 0,
                        "error_codes": {
                            reply.code: 1
                            for reply in (opened, read)
                            if reply.code is not None
                        },
                    }
                )
                | {"measure": "real_page"},
            )
            stop = rules.record(target, round_index, outcome, self.clock.now())
            if stop in (Stop.END_DAY, Stop.STOP_RUN):
                return stop
        self.store.append(
            MEASURES_FILE,
            public_record(
                {
                    "part": PART,
                    "engine": engine.value,
                    "round": round_index,
                    "tree_bytes": browser.tree_bytes(),
                }
            )
            | {"measure": MEASURE},
        )
        return Stop.CONTINUE

    def __call__(self, rounds: Iterable[int], open_browser: Opener) -> Stop:
        keyed = {target.key: target for target in self.targets}
        rules = replay_rules(
            (
                record
                for record in self.store.records(MEASURES_FILE)
                if record.get("measure") == "real_page"
            ),
            keyed,
        )
        done = {
            (int(str(record["round"])), str(record["engine"]))
            for record in self.store.records(MEASURES_FILE)
            if record.get("measure") == MEASURE
        }
        for round_index in rounds:
            for engine in round_order(round_index):
                if (round_index, engine.value) in done:
                    continue
                self.progress(f"real pages round {round_index} {engine.value}")
                with open_browser(self.arms[engine]) as browser:
                    stop = self.session(browser, engine, round_index, rules)
                if stop is not Stop.CONTINUE:
                    self.progress(f"stopping: {stop.value}")
                    return stop
        return Stop.CONTINUE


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
