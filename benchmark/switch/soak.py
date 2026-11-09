from __future__ import annotations

import math
import os
import random
import signal
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final, Protocol

from benchmark.broker import IsolatedBroker
from benchmark.efficiency.usage import (
    MacUsageReader,
    browser_pids,
    descendants,
    process_records,
)
from benchmark.server import FixtureServer
from benchmark.switch.arms import Arm
from benchmark.switch.client import Client, Reply, first_ref
from benchmark.switch.decision import Finding
from live_web.browser_processes import ProcessRecord
from live_web.protocol.warning_codes import TABS_RECLAIMED
from live_web.registry import BROWSER_IDLE_STOP_SECONDS, SESSION_TABS_RECLAIM_SECONDS

SOAK_PAGES: Final = (
    "/listing",
    "/docs/",
    "/article/sourdough-hydration",
    "/reviews",
    "/shop-a/",
    "/shop-b/",
    "/search",
    "/shop-a/kettles",
)
MARGIN_SLACK_MINUTES: Final = 2.0
GROWTH_FLOOR_MB_PER_HOUR: Final = 50.0
RATIO_MARGIN: Final = 0.10
RECOVERY_LIMIT_SECONDS: Final = 120.0
KILL_AFTER_SECONDS: Final = 2.0
WAIT_TEXT: Final = "never-shown-on-any-fixture"


class Phase(StrEnum):
    ACTIVE = "active"
    RECLAIM = "reclaim"
    IDLE = "idle"
    RECOVERY = "recovery"


@dataclass(frozen=True)
class SoakPlan:
    active_minutes: float = 50.0
    reclaim_minutes: float = SESSION_TABS_RECLAIM_SECONDS / 60 + MARGIN_SLACK_MINUTES
    idle_minutes: float = BROWSER_IDLE_STOP_SECONDS / 60 + MARGIN_SLACK_MINUTES
    sample_minutes: float = 5.0
    sessions: int = 4
    tabs_per_session: int = 2
    think_seconds: tuple[float, float] = (1.0, 3.0)
    seed: int = 381

    @property
    def total_minutes(self) -> float:
        return self.active_minutes + self.reclaim_minutes + self.idle_minutes


@dataclass(frozen=True)
class Sample:
    phase: Phase
    minutes: float
    footprint_mb: float
    processes: int


class Sampler(Protocol):
    def __call__(self) -> tuple[float, int]: ...


class Clock(Protocol):
    def now(self) -> float: ...

    def sleep(self, seconds: float) -> None: ...


class RealClock:
    def now(self) -> float:
        return time.monotonic()

    def sleep(self, seconds: float) -> None:
        time.sleep(max(0.0, seconds))


@dataclass
class SoakRun:
    engine: str
    samples: list[Sample] = field(default_factory=list)
    latencies: dict[Phase, list[tuple[float, float]]] = field(default_factory=dict)
    errors: dict[str, int] = field(default_factory=dict)
    command_seconds: dict[str, list[float]] = field(default_factory=dict)
    tabs_before_reclaim: int = 0
    tabs_after_reclaim: int = 0
    reclaim_warned: bool = False
    idle_processes: int = -1
    restart_seconds: float = -1.0
    killed_code: str | None = None
    recovery_seconds: float = -1.0
    recovered: bool = False
    leaked_processes: int = -1

    def record(self, phase: Phase, minutes: float, reply: Reply) -> None:
        self.latencies.setdefault(phase, []).append((minutes, reply.seconds))
        command = reply.arguments[0] if reply.arguments else "unknown"
        self.command_seconds.setdefault(f"{phase.value}:{command}", []).append(
            reply.seconds
        )
        if not reply.ok:
            key = f"{phase.value}:{command}:{reply.code or reply.status}"
            self.errors[key] = self.errors.get(key, 0) + 1


def cycle_commands(base_url: str, page: str, tab: str) -> list[tuple[str, ...]]:
    return [
        ("open", base_url + page, "--tab", tab),
        ("read", "--tab", tab),
        ("find", "role", "link", "--limit", "3", "--tab", tab),
        ("scroll", "down", "600", "--tab", tab),
        ("snapshot", "-i", "--tab", tab),
        ("look", "--tab", tab),
    ]


class Soak:
    def __init__(
        self,
        plan: SoakPlan,
        engine: str,
        base_url: str,
        clients: Sequence[Client],
        sampler: Sampler,
        kill_browser: Callable[[], bool],
        clock: Clock | None = None,
    ) -> None:
        if len(clients) != plan.sessions:
            raise ValueError("one client per session")
        self.plan = plan
        self.base_url = base_url
        self.clients = list(clients)
        self.sampler = sampler
        self.kill_browser = kill_browser
        self.clock = clock or RealClock()
        self.random = random.Random(f"{plan.seed}:{engine}")
        self.run = SoakRun(engine)
        self.tabs: dict[int, list[str]] = {}
        self.started = 0.0
        self.next_sample = 0.0
        self.turn = 0

    def minutes(self) -> float:
        return (self.clock.now() - self.started) / 60

    def sample(self, phase: Phase, force: bool = False) -> None:
        if not force and self.clock.now() < self.next_sample:
            return
        footprint, processes = self.sampler()
        self.run.samples.append(Sample(phase, self.minutes(), footprint, processes))
        self.next_sample = self.clock.now() + self.plan.sample_minutes * 60

    def send(self, phase: Phase, session: int, *arguments: str) -> Reply:
        reply = self.clients[session](*arguments)
        self.run.record(phase, self.minutes(), reply)
        return reply

    def open_tabs(self) -> None:
        for session in range(self.plan.sessions):
            opened = []
            for index in range(self.plan.tabs_per_session):
                page = SOAK_PAGES[
                    (session * self.plan.tabs_per_session + index) % len(SOAK_PAGES)
                ]
                reply = self.send(
                    Phase.ACTIVE, session, "tab", "new", self.base_url + page
                )
                tab = reply.result.get("tab_id")
                if isinstance(tab, str):
                    opened.append(tab)
            self.tabs[session] = opened

    def step(self, phase: Phase, sessions: Sequence[int]) -> None:
        session = sessions[self.turn % len(sessions)]
        self.turn += 1
        tabs = self.tabs.get(session) or []
        if not tabs:
            return
        tab = tabs[self.turn % len(tabs)]
        page = SOAK_PAGES[self.turn % len(SOAK_PAGES)]
        for arguments in cycle_commands(self.base_url, page, tab):
            reply = self.send(phase, session, *arguments)
            if arguments[0] == "find" and reply.ok:
                ref = first_ref(reply)
                if ref is not None:
                    self.send(phase, session, "click", ref, "--tab", tab)
                    self.send(phase, session, "back", "--tab", tab)
            self.clock.sleep(self.random.uniform(*self.plan.think_seconds))
        self.sample(phase)

    def drive(self, phase: Phase, sessions: Sequence[int], minutes: float) -> None:
        until = self.clock.now() + minutes * 60
        while self.clock.now() < until:
            self.step(phase, sessions)

    def tab_count(self, session: int) -> int:
        reply = self.send(Phase.RECLAIM, session, "tab", "list")
        if TABS_RECLAIMED in reply.warnings:
            self.run.reclaim_warned = True
        tabs = reply.result.get("tabs")
        return len(tabs) if isinstance(tabs, list) else -1

    def idle(self) -> None:
        until = self.clock.now() + self.plan.idle_minutes * 60
        while self.clock.now() < until:
            self.sample(Phase.IDLE)
            self.clock.sleep(
                min(self.plan.sample_minutes * 60, until - self.clock.now())
            )
        self.sample(Phase.IDLE, force=True)
        self.run.idle_processes = self.run.samples[-1].processes
        reply = self.send(Phase.IDLE, 0, "tab", "list")
        self.run.restart_seconds = reply.seconds if reply.ok else -1.0

    def recover(self) -> None:
        tab = self.send(Phase.RECOVERY, 0, "tab", "new", self.base_url + SOAK_PAGES[0])
        tab_id = str(tab.result.get("tab_id", ""))
        holder: list[Reply] = []
        waiter = threading.Thread(
            target=lambda: holder.append(
                self.clients[0](
                    "wait", "--text", WAIT_TEXT, "--tab", tab_id, "--timeout", "30s"
                )
            )
        )
        waiter.start()
        self.clock.sleep(KILL_AFTER_SECONDS)
        killed_at = self.clock.now()
        if not self.kill_browser():
            waiter.join()
            return
        waiter.join()
        self.run.killed_code = holder[0].code if holder else None
        while self.clock.now() - killed_at < RECOVERY_LIMIT_SECONDS:
            listed = self.send(Phase.RECOVERY, 0, "tab", "list")
            if listed.ok:
                break
            self.clock.sleep(1.0)
        opened = self.send(
            Phase.RECOVERY, 0, "tab", "new", self.base_url + SOAK_PAGES[1]
        )
        read = self.send(Phase.RECOVERY, 0, "read")
        self.run.recovery_seconds = self.clock.now() - killed_at
        self.run.recovered = (
            opened.ok and read.ok and self.run.recovery_seconds < RECOVERY_LIMIT_SECONDS
        )

    def __call__(self) -> SoakRun:
        self.started = self.clock.now()
        everyone = list(range(self.plan.sessions))
        self.open_tabs()
        self.sample(Phase.ACTIVE, force=True)
        self.drive(Phase.ACTIVE, everyone, self.plan.active_minutes)
        self.run.tabs_before_reclaim = self.tab_count(0)
        self.drive(Phase.RECLAIM, everyone[1:], self.plan.reclaim_minutes)
        self.run.tabs_after_reclaim = self.tab_count(0)
        self.idle()
        self.recover()
        return self.run


def percentile(values: Sequence[float], share: float) -> float:
    if not values:
        return math.nan
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, max(0, math.ceil(share * len(ordered)) - 1))]


def growth_mb_per_hour(samples: Sequence[Sample]) -> float:
    active = [
        sample for sample in samples if sample.phase in (Phase.ACTIVE, Phase.RECLAIM)
    ]
    if len(active) < 2:
        return 0.0
    mean_x = sum(sample.minutes for sample in active) / len(active)
    mean_y = sum(sample.footprint_mb for sample in active) / len(active)
    spread = sum((sample.minutes - mean_x) ** 2 for sample in active)
    if spread == 0:
        return 0.0
    slope = (
        sum(
            (sample.minutes - mean_x) * (sample.footprint_mb - mean_y)
            for sample in active
        )
        / spread
    )
    return slope * 60


def p95_drift(run: SoakRun) -> float:
    active = run.latencies.get(Phase.ACTIVE, []) + run.latencies.get(Phase.RECLAIM, [])
    if len(active) < 20:
        return 1.0
    ordered = sorted(active)
    tenth = max(1, len(ordered) // 10)
    first = percentile([seconds for _minute, seconds in ordered[: tenth * 2]], 0.95)
    last = percentile([seconds for _minute, seconds in ordered[-tenth * 2 :]], 0.95)
    return last / first if first > 0 else 1.0


def summary(run: SoakRun) -> dict[str, object]:
    every = [
        seconds for values in run.latencies.values() for _minute, seconds in values
    ]
    return {
        "part": "D",
        "measure": "soak",
        "engine": run.engine,
        "commands": len(every),
        "errors": dict(run.errors),
        "p50_seconds": round(percentile(every, 0.5), 3),
        "p95_seconds": round(percentile(every, 0.95), 3),
        "p95_drift": round(p95_drift(run), 3),
        "p95_by_command": {
            key: round(percentile(seconds, 0.95), 3)
            for key, seconds in sorted(run.command_seconds.items())
        },
        "peak_mb": round(
            max((sample.footprint_mb for sample in run.samples), default=0.0), 1
        ),
        "growth_mb_per_hour": round(growth_mb_per_hour(run.samples), 1),
        "tabs_before_reclaim": run.tabs_before_reclaim,
        "tabs_after_reclaim": run.tabs_after_reclaim,
        "reclaimed": run.reclaim_warned,
        "idle_processes": run.idle_processes,
        "idle_stopped": run.idle_processes == 0,
        "restart_seconds": round(run.restart_seconds, 2),
        "killed_code": run.killed_code,
        "recovery_seconds": round(run.recovery_seconds, 2),
        "recovered": run.recovered,
        "leaked_processes": run.leaked_processes,
        "samples": [
            {
                "phase": sample.phase.value,
                "minutes": round(sample.minutes, 1),
                "footprint_mb": round(sample.footprint_mb, 1),
                "processes": sample.processes,
            }
            for sample in run.samples
        ],
    }


def soak_findings(
    baseline: Mapping[str, object], candidate: Mapping[str, object]
) -> list[Finding]:
    found = []
    for flag in ("reclaimed", "idle_stopped", "recovered"):
        if baseline.get(flag) is True and candidate.get(flag) is not True:
            found.append(Finding(f"soak:{flag}", f"{flag} held on the baseline only"))
    if int(str(candidate.get("leaked_processes", 0))) > 0:
        found.append(
            Finding(
                "soak:leaked_processes",
                f"{candidate['leaked_processes']} browser processes outlived the broker",
            )
        )
    drift = (
        float(str(baseline.get("p95_drift", 1))),
        float(str(candidate.get("p95_drift", 1))),
    )
    if drift[1] > drift[0] * (1 + RATIO_MARGIN) and drift[1] > 1 + RATIO_MARGIN:
        found.append(
            Finding(
                "soak:p95_drift", f"p95 drift {drift[1]:.2f} against {drift[0]:.2f}"
            )
        )
    growth = (
        float(str(baseline.get("growth_mb_per_hour", 0))),
        float(str(candidate.get("growth_mb_per_hour", 0))),
    )
    if growth[1] > GROWTH_FLOOR_MB_PER_HOUR and growth[1] > growth[0] * (
        1 + RATIO_MARGIN
    ):
        found.append(
            Finding(
                "soak:growth",
                f"memory growth {growth[1]:.0f} MB/h against {growth[0]:.0f} MB/h",
            )
        )
    errors = (
        _error_total(baseline.get("errors")),
        _error_total(candidate.get("errors")),
    )
    if errors[1] > errors[0]:
        found.append(
            Finding("soak:errors", f"{errors[1]} failed commands against {errors[0]}")
        )
    return found


def _error_total(value: object) -> int:
    if not isinstance(value, Mapping):
        return 0
    return sum(
        int(str(count))
        for key, count in value.items()
        if not str(key).startswith(f"{Phase.RECOVERY.value}:")
    )


def main_browser_pid(
    records: Sequence[ProcessRecord], broker_pid: int, browser_dir: Path
) -> int | None:
    family = descendants(records, broker_pid)
    prefixes = (f"{browser_dir}/", f"{browser_dir.resolve()}/")
    browsers = {
        record.pid: record.parent_pid
        for record in records
        if record.pid in family and record.command.startswith(prefixes)
    }
    roots = [pid for pid, parent in browsers.items() if parent not in browsers]
    return min(roots) if roots else None


def kill(pid: int | None) -> bool:
    if pid is None:
        return False
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return False
    return True


def leaked(root: Path, records: Sequence[ProcessRecord]) -> int:
    marker = str(root)
    return sum(
        1 for record in records if marker in record.command and not record.defunct
    )


def soak_arm(
    arm: Arm, plan: SoakPlan, server: FixtureServer, executable_dir: Path
) -> dict[str, object]:
    reader = MacUsageReader()
    broker = IsolatedBroker(
        browser_dir=arm.browser_dir,
        addon_path=arm.addon_value,
        executable_dir=executable_dir,
        engine=arm.engine,
        machine_identity=arm.machine_identity,
        phishing_list=arm.phishing_list,
    )
    try:
        broker.start()
        broker_pid = broker.pid
        assert broker_pid is not None

        def sample() -> tuple[float, int]:
            pids = browser_pids(process_records(), broker_pid, arm.browser_dir)
            usage = reader.read_tree(pids)
            return usage.phys_footprint_bytes / 1e6, len(pids)

        def kill_browser() -> bool:
            return kill(
                main_browser_pid(process_records(), broker_pid, arm.browser_dir)
            )

        environment = broker.agent_environment()
        clients = [
            Client(executable_dir / "live-web", environment, f"soak-{index}")
            for index in range(plan.sessions)
        ]
        run = Soak(
            plan, arm.engine.value, server.base_url, clients, sample, kill_browser
        )()
        broker.stop()
        time.sleep(5)
        run.leaked_processes = leaked(broker.root, process_records())
        return summary(run)
    finally:
        broker.close()


def soak_engines(
    arms: Sequence[Arm], plan: SoakPlan, executable_dir: Path
) -> list[dict[str, object]]:
    with FixtureServer() as server, ThreadPoolExecutor(len(arms)) as pool:
        futures = [
            pool.submit(soak_arm, arm, plan, server, executable_dir) for arm in arms
        ]
        return [future.result() for future in futures]
