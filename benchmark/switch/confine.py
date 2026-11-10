from __future__ import annotations

import json
import os
import select
import sqlite3
import subprocess
import threading
import time
from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final

from benchmark.pi_stream import PiRun
from benchmark.switch.broker_filter import LOOPBACK_SITE
from benchmark.switch.public import Load, off_list
from benchmark.switch.reaper import kill_group, reap
from benchmark.switch.sandbox import SandboxMark
from benchmark.switch.targets import Target
from benchmark.switch.trace import JOURNAL_FILE, load_moment, read_only_uri
from live_web.page_classifier import PageClass

WATCH_SECONDS: Final = 0.25
TASK_LOAD_CAP: Final = 5
READ_CHUNK: Final = 65536
DRAIN_SECONDS: Final = 5.0
EXIT_WAIT_SECONDS: Final = 10.0
STOPPING_CLASSES: Final = frozenset(
    {
        PageClass.CHALLENGE.value,
        PageClass.BLOCKED.value,
        PageClass.VERIFICATION.value,
    }
)


class JournalUnreadable(RuntimeError):
    pass


def journal_loads(path: Path, after: int = 0) -> list[tuple[int, Load]]:
    if not path.is_file():
        raise JournalUnreadable(f"the isolated journal at {path} is missing")
    try:
        connection = sqlite3.connect(read_only_uri(path), uri=True)
        try:
            found = connection.execute(
                "SELECT sequence, site, page_class, vendor, challenge_outcome,"
                " timestamp_us FROM journal_events"
                " WHERE event_type = 'page.load' AND sequence > ? ORDER BY sequence",
                (after,),
            ).fetchall()
        finally:
            connection.close()
    except sqlite3.Error as error:
        raise JournalUnreadable(
            f"the isolated journal is unreadable: {error}"
        ) from error
    return [
        (
            int(sequence),
            {
                "site": site,
                "page_class": page_class,
                "vendor": vendor,
                "challenge_outcome": challenge_outcome,
                "at": load_moment(timestamp),
            },
        )
        for sequence, site, page_class, vendor, challenge_outcome, timestamp in found
    ]


def committed_loads(path: Path | None) -> list[Load]:
    if path is None:
        return []
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        return []
    except OSError as error:
        raise JournalUnreadable(f"the load file is unreadable: {error}") from error
    loads: list[Load] = []
    for line in data.split(b"\n")[:-1]:
        try:
            record = json.loads(line)
            site, at = record["site"], int(record["at"])
        except (ValueError, KeyError, TypeError) as error:
            raise JournalUnreadable(f"the load file is torn: {error}") from error
        loads.append(
            {
                "site": site if isinstance(site, str) else None,
                "page_class": None,
                "vendor": None,
                "challenge_outcome": None,
                "at": load_moment(at),
            }
        )
    return loads


def counted_loads(journal: Sequence[Load], committed: Sequence[Load]) -> list[Load]:
    return [*journal, *committed[len(journal) :]]


class StopReason(StrEnum):
    OFF_LIST = "off_list"
    CHALLENGE = "challenge"
    LOAD_CAP = "load_cap"
    JOURNAL = "journal"


OffList = Callable[[Load], bool]


def target_off_list(target: Target) -> OffList:
    return lambda load: off_list(load, target)


def loopback_off_list(load: Load) -> bool:
    return load.get("site") != LOOPBACK_SITE


def stop_reason(
    loads: Sequence[Load],
    outside: OffList,
    cap: int | None,
    committed: Sequence[Load] = (),
) -> StopReason | None:
    if any(outside(load) for load in (*committed, *loads)):
        return StopReason.OFF_LIST
    if any(load.get("page_class") in STOPPING_CLASSES for load in loads):
        return StopReason.CHALLENGE
    if cap is not None and len(counted_loads(loads, committed)) > cap:
        return StopReason.LOAD_CAP
    return None


@dataclass
class JournalWatcher:
    data_dir: Path
    outside: OffList
    cap: int | None = TASK_LOAD_CAP
    interval: float = WATCH_SECONDS
    load_file: Path | None = None
    loads: list[Load] = field(default_factory=list)
    committed: list[Load] = field(default_factory=list)
    reason: StopReason | None = None
    _sequence: int = 0
    _done: threading.Event = field(default_factory=threading.Event)
    _thread: threading.Thread | None = None

    def poll(self) -> StopReason | None:
        try:
            found = journal_loads(self.data_dir / JOURNAL_FILE, self._sequence)
            self.committed = committed_loads(self.load_file)
        except JournalUnreadable:
            self.reason = self.reason or StopReason.JOURNAL
            return self.reason
        for sequence, load in found:
            self._sequence = sequence
            self.loads.append(load)
        if self.reason is None:
            self.reason = stop_reason(
                self.loads, self.outside, self.cap, self.committed
            )
        return self.reason

    @property
    def counted(self) -> list[Load]:
        return counted_loads(self.loads, self.committed)

    def start(self, stop: Callable[[], None]) -> None:
        def watch() -> None:
            while not self._done.is_set():
                if self.poll() is not None:
                    stop()
                    return
                self._done.wait(self.interval)

        self._thread = threading.Thread(target=watch, daemon=True)
        self._thread.start()

    def finish(self) -> StopReason | None:
        self._done.set()
        if self._thread is not None:
            self._thread.join()
        return self.poll()


@dataclass(frozen=True)
class Confined:
    run: PiRun
    elapsed: float
    exit_code: int | None
    timed_out: bool
    stopped: StopReason | None
    reaped: frozenset[int]


def _drain(stream: int, chunks: list[bytes], until: float) -> None:
    while time.monotonic() < until:
        ready, _, _ = select.select(
            [stream], [], [], max(0.0, until - time.monotonic())
        )
        if not ready:
            return
        chunk = os.read(stream, READ_CHUNK)
        if not chunk:
            return
        chunks.append(chunk)


def run_confined(
    command: Sequence[str],
    environment: Mapping[str, str],
    cwd: Path,
    timeout: float,
    parse: Callable[[Iterable[str]], PiRun],
    watcher: JournalWatcher,
    scratch: Collection[Path],
    broker_pid: Callable[[], int | None] = lambda: None,
    broker_root: Path | None = None,
    marks: Collection[SandboxMark] = (),
) -> Confined:
    roots: list[int] = []
    paths = list(scratch)
    started = time.monotonic()
    process = subprocess.Popen(
        list(command),
        env=dict(environment),
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    assert process.stdout is not None
    stream = process.stdout.fileno()
    stop = threading.Event()
    watcher.start(stop.set)
    chunks: list[bytes] = []
    timed_out = False
    try:
        deadline = started + timeout
        while process.poll() is None and not stop.is_set():
            if time.monotonic() >= deadline:
                timed_out = True
                break
            _drain(stream, chunks, min(deadline, time.monotonic() + WATCH_SECONDS))
        roots.append(process.pid)
        if stop.is_set() or timed_out:
            broker = broker_pid()
            kill_group(broker)
            roots += [] if broker is None else [broker]
            paths += [] if broker_root is None else [broker_root]
        reaped = reap(roots, paths, marks=marks)
        _drain(stream, chunks, time.monotonic() + DRAIN_SECONDS)
        try:
            process.wait(EXIT_WAIT_SECONDS)
        except subprocess.TimeoutExpired:
            reaped |= reap(roots, paths, marks=marks)
            process.wait(EXIT_WAIT_SECONDS)
    finally:
        process.stdout.close()
        stopped = watcher.finish()
    text = b"".join(chunks).decode("utf-8", errors="replace")
    return Confined(
        parse(text.splitlines()),
        time.monotonic() - started,
        process.returncode,
        timed_out,
        stopped,
        frozenset(reaped),
    )
