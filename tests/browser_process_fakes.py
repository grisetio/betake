from __future__ import annotations

from collections.abc import Callable, Sequence
from pathlib import Path

from betake.browser_processes import (
    BrowserProcesses,
    ProcessRecord,
    ProcessTableError,
    ShutdownPolicy,
)
from tests.hang_guard import HANG_GUARD_SECONDS

OWNER = 100
PROFILE = Path("/profiles/betake")
FAST = ShutdownPolicy(
    graceful_timeout=0.15,
    terminate_timeout=0.15,
    kill_timeout=0.15,
    poll_interval=0.01,
)
PATIENT = ShutdownPolicy(
    graceful_timeout=HANG_GUARD_SECONDS,
    terminate_timeout=FAST.terminate_timeout,
    kill_timeout=FAST.kill_timeout,
    poll_interval=FAST.poll_interval,
)


def record(
    pid: int,
    parent_pid: int,
    command: str = "worker",
    *,
    started: str = "t0",
    defunct: bool = False,
) -> ProcessRecord:
    return ProcessRecord(pid, parent_pid, started, command, defunct)


def browser_command(profile: Path = PROFILE) -> str:
    return f"/firefox -no-remote -profile {profile} about:blank"


PINNED_EXECUTABLE = "/pinned/firefox"


def leftover_command(
    profile: Path = PROFILE, executable: str = PINNED_EXECUTABLE
) -> str:
    return f"{executable} -no-remote -profile {profile} about:blank"


def leftover_records(
    profile: Path = PROFILE,
    base: int = 400,
    parent_pid: int = 1,
    executable: str = PINNED_EXECUTABLE,
) -> list[ProcessRecord]:
    return [
        record(base, parent_pid, leftover_command(profile, executable)),
        record(base + 1, base, "plugin-container -contentproc"),
        record(base + 2, base, "plugin-container -isForBrowser"),
    ]


LEFTOVER_TREE = (400, 401, 402)


def browser_records(profile: Path = PROFILE, base: int = 300) -> list[ProcessRecord]:
    return [
        record(base - 100, OWNER, "node cli.js run-driver"),
        record(base, base - 100, browser_command(profile)),
        record(base + 1, base, "plugin-container -contentproc"),
        record(base + 2, base, "plugin-container -isForBrowser"),
    ]


def browser_pids(base: int = 300) -> tuple[int, ...]:
    return (base - 100, base, base + 1, base + 2)


class FakeProcessTable:
    def __init__(self, *records: ProcessRecord) -> None:
        self.records = {item.pid: item for item in records}
        self.sent: list[tuple[int, int]] = []
        self.immune: set[tuple[int, int]] = set()
        self.exits_after_snapshots: dict[int, int] = {}
        self.snapshots = 0
        self.failing = False
        self.observers: list[Callable[[], object]] = []

    def snapshot(self) -> Sequence[ProcessRecord]:
        if self.failing:
            raise ProcessTableError("unavailable")
        self.snapshots += 1
        for pid, limit in list(self.exits_after_snapshots.items()):
            if self.snapshots >= limit:
                self.records.pop(pid, None)
                del self.exits_after_snapshots[pid]
        for observer in self.observers:
            observer()
        return list(self.records.values())

    def send(self, pid: int, signal_number: int) -> None:
        self.sent.append((pid, signal_number))
        if (pid, signal_number) in self.immune:
            return
        self.records.pop(pid, None)

    def exit_all(self, *pids: int) -> None:
        for pid in pids:
            self.records.pop(pid, None)


def browser_tree() -> FakeProcessTable:
    return FakeProcessTable(
        *browser_records(),
        record(800, OWNER, "node cli.js run-driver"),
        record(900, 800, browser_command(Path("/profiles/other-test"))),
        record(901, 900, "plugin-container -contentproc"),
        record(950, 1, browser_command(Path("/profiles/managed"))),
        record(951, 950, "plugin-container -contentproc"),
    )


BROWSER_TREE = browser_pids()
BYSTANDERS = (800, 900, 901, 950, 951)


def fake_processes(
    table: FakeProcessTable,
    profile: Path = PROFILE,
    policy: ShutdownPolicy = FAST,
) -> BrowserProcesses:
    return BrowserProcesses(
        profile, table=table, policy=policy, owner_pid=lambda: OWNER
    )
