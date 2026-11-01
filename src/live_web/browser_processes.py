from __future__ import annotations

import asyncio
import itertools
import math
import os
import signal
import subprocess
from collections import defaultdict, deque
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

_MAX_LINEAGE_DEPTH = 64


class ProcessTableError(Exception):
    pass


@dataclass(frozen=True)
class ProcessRecord:
    pid: int
    parent_pid: int
    started: str
    command: str
    defunct: bool = False


class ProcessTable(Protocol):
    def snapshot(self) -> Sequence[ProcessRecord]: ...

    def send(self, pid: int, signal_number: int) -> None: ...


PROCESS_COLUMNS = "pid=,ppid=,lstart=,command="
STATE_COLUMNS = "pid=,stat="
_START_FIELDS = 5


def parse_process_states(listing: str) -> dict[int, str]:
    states: dict[int, str] = {}
    for line in listing.splitlines():
        fields = line.split()
        if len(fields) != 2:
            continue
        try:
            states[int(fields[0])] = fields[1]
        except ValueError:
            continue
    return states


def parse_process_table(listing: str, states: str) -> list[ProcessRecord]:
    state_by_pid = parse_process_states(states)
    records: list[ProcessRecord] = []
    for line in listing.splitlines():
        fields = line.split(None, 2 + _START_FIELDS)
        if len(fields) < 3 + _START_FIELDS:
            continue
        try:
            pid = int(fields[0])
            parent_pid = int(fields[1])
        except ValueError:
            continue
        records.append(
            ProcessRecord(
                pid=pid,
                parent_pid=parent_pid,
                started=" ".join(fields[2 : 2 + _START_FIELDS]),
                command=fields[2 + _START_FIELDS],
                defunct=state_by_pid.get(pid, "").startswith("Z"),
            )
        )
    return records


class PsProcessTable:
    def snapshot(self) -> Sequence[ProcessRecord]:
        listing = self._run(PROCESS_COLUMNS)
        return parse_process_table(listing, self._run(STATE_COLUMNS))

    @staticmethod
    def _run(columns: str) -> str:
        try:
            completed = subprocess.run(
                ["ps", "-axwwo", columns],
                check=True,
                capture_output=True,
                text=True,
                timeout=10,
            )
        except (OSError, subprocess.SubprocessError, UnicodeError) as error:
            raise ProcessTableError("the process table is unavailable") from error
        return completed.stdout

    def send(self, pid: int, signal_number: int) -> None:
        try:
            os.kill(pid, signal_number)
        except ProcessLookupError:
            return


@dataclass(frozen=True)
class ShutdownPolicy:
    graceful_timeout: float = 10.0
    terminate_timeout: float = 5.0
    kill_timeout: float = 5.0
    poll_interval: float = 0.1

    def __post_init__(self) -> None:
        for name in (
            "graceful_timeout",
            "terminate_timeout",
            "kill_timeout",
            "poll_interval",
        ):
            value = getattr(self, name)
            if not math.isfinite(value) or value < 0:
                raise ValueError(f"{name} must be a non-negative finite number")
        if self.poll_interval == 0:
            raise ValueError("poll_interval must be positive")


@dataclass(frozen=True)
class CloseOutcome:
    exited: bool
    shutdown_error: Exception | None = None


@dataclass(frozen=True)
class _Survey:
    members: tuple[ProcessRecord, ...]
    strangers: tuple[ProcessRecord, ...]

    @property
    def clear(self) -> bool:
        return not self.members and not self.strangers


class BrowserProcesses:
    def __init__(
        self,
        profile_dir: Path,
        *,
        table: ProcessTable | None = None,
        policy: ShutdownPolicy | None = None,
        owner_pid: Callable[[], int] = os.getpid,
    ) -> None:
        profile = Path(profile_dir)
        self._profile_paths = frozenset((str(profile), str(profile.resolve())))
        self._profile_arguments = frozenset(
            f" -profile {path}" for path in self._profile_paths
        )
        self._table: ProcessTable = table if table is not None else PsProcessTable()
        self._policy = policy if policy is not None else ShutdownPolicy()
        self._owner_pid = owner_pid
        self._members: dict[int, str] = {}

    @property
    def tracking(self) -> bool:
        return bool(self._members)

    async def adopt(self) -> None:
        try:
            await self._survey()
        except ProcessTableError:
            return

    async def close(
        self, shutdown: Callable[[], Awaitable[None]] | None
    ) -> CloseOutcome:
        loop = asyncio.get_running_loop()
        policy = self._policy
        shutdown_error: Exception | None = None
        task: asyncio.Future[None] | None = None
        graceful_deadline = loop.time() + policy.graceful_timeout
        if shutdown is not None:
            await self.adopt()
            task = asyncio.ensure_future(shutdown())
            await asyncio.wait({task}, timeout=policy.graceful_timeout)
            if task.done() and not task.cancelled():
                shutdown_error = _as_exception(task.exception())
        exited = await self._await_exit(max(0.0, graceful_deadline - loop.time()))
        if not exited:
            exited = await self._escalate(signal.SIGTERM, policy.terminate_timeout)
        if not exited:
            exited = await self._escalate(signal.SIGKILL, policy.kill_timeout)
        if task is not None:
            await self._settle(task)
        if exited:
            self._members.clear()
        return CloseOutcome(exited, shutdown_error)

    async def reap_leftovers(self, executable: str, *, profile_lock_held: bool) -> bool:
        try:
            records = await asyncio.to_thread(self._table.snapshot)
        except ProcessTableError:
            return False
        live = {record.pid: record for record in records if not record.defunct}
        owner = self._owner_pid()
        executables = frozenset((executable, os.path.realpath(executable)))
        ambiguous = self._paths_are_ambiguous(executables)
        mentions = [
            record for record in live.values() if self._launches_profile(record)
        ]
        roots: list[ProcessRecord] = []
        for record in mentions:
            descends_from_owner = self._descends_from(record, live, owner)
            if descends_from_owner is None:
                return False
            if descends_from_owner:
                continue
            if ambiguous:
                return False
            if not self._is_pinned_browser(record, executables):
                continue
            if not self._names_profile_exactly(record):
                continue
            if not self._is_orphan(record, live):
                return False
            roots.append(record)
        if not roots:
            return True
        if not profile_lock_held:
            return False
        known = {record.pid: record.started for record in roots}
        self._grow_tree(live, known)
        return await self._terminate_leftovers(known)

    async def _terminate_leftovers(self, known: dict[int, str]) -> bool:
        stages = (
            (signal.SIGTERM, self._policy.terminate_timeout),
            (signal.SIGKILL, self._policy.kill_timeout),
        )
        for signal_number, timeout in stages:
            try:
                tree = await self._leftover_tree(known)
            except ProcessTableError:
                return False
            if not tree:
                return True
            for record in tree:
                try:
                    self._table.send(record.pid, signal_number)
                except OSError:
                    continue
            if await self._leftovers_exited(known, timeout):
                return True
        return False

    async def _leftovers_exited(self, known: dict[int, str], timeout: float) -> bool:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout
        while True:
            try:
                if not await self._leftover_tree(known):
                    return True
            except ProcessTableError:
                pass
            remaining = deadline - loop.time()
            if remaining <= 0:
                return False
            await asyncio.sleep(min(self._policy.poll_interval, remaining))

    async def _leftover_tree(self, known: dict[int, str]) -> tuple[ProcessRecord, ...]:
        records = await asyncio.to_thread(self._table.snapshot)
        live = {record.pid: record for record in records if not record.defunct}
        return self._grow_tree(live, known)

    @staticmethod
    def _grow_tree(
        live: dict[int, ProcessRecord], known: dict[int, str]
    ) -> tuple[ProcessRecord, ...]:
        children: dict[int, list[int]] = defaultdict(list)
        for record in live.values():
            children[record.parent_pid].append(record.pid)
        pending = [
            pid
            for pid, started in known.items()
            if pid in live and live[pid].started == started
        ]
        visited: set[int] = set()
        while pending:
            pid = pending.pop()
            if pid in visited:
                continue
            visited.add(pid)
            known[pid] = live[pid].started
            pending.extend(children[pid])
        return tuple(live[pid] for pid in visited)

    def _paths_are_ambiguous(self, executables: frozenset[str]) -> bool:
        return any(
            any(character.isspace() for character in path)
            for path in (*executables, *self._profile_paths)
        )

    @staticmethod
    def _is_pinned_browser(record: ProcessRecord, executables: frozenset[str]) -> bool:
        return any(
            record.command == path or record.command.startswith(f"{path} ")
            for path in executables
        )

    def _names_profile_exactly(self, record: ProcessRecord) -> bool:
        tokens = record.command.split()
        return any(
            token == "-profile" and following in self._profile_paths
            for token, following in itertools.pairwise(tokens)
        )

    @staticmethod
    def _is_orphan(record: ProcessRecord, live: dict[int, ProcessRecord]) -> bool:
        return record.parent_pid <= 1 or record.parent_pid not in live

    @staticmethod
    def _descends_from(
        record: ProcessRecord, live: dict[int, ProcessRecord], owner: int
    ) -> bool | None:
        parent_pid = record.parent_pid
        for _depth in range(_MAX_LINEAGE_DEPTH):
            if parent_pid == owner:
                return True
            parent = live.get(parent_pid)
            if parent is None or parent_pid <= 1:
                return False
            parent_pid = parent.parent_pid
        return None

    async def _settle(self, task: asyncio.Future[None]) -> None:
        if not task.done():
            await asyncio.wait({task}, timeout=self._policy.terminate_timeout)
        if not task.done():
            task.cancel()
            await asyncio.wait({task}, timeout=self._policy.terminate_timeout)
        if task.done() and not task.cancelled():
            task.exception()

    async def _escalate(self, signal_number: int, timeout: float) -> bool:
        try:
            survey = await self._survey()
        except ProcessTableError:
            return False
        if not survey.members:
            return survey.clear
        for record in survey.members:
            try:
                self._table.send(record.pid, signal_number)
            except OSError:
                continue
        return await self._await_exit(timeout)

    async def _await_exit(self, timeout: float) -> bool:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout
        while True:
            try:
                clear = (await self._survey()).clear
            except ProcessTableError:
                clear = False
            if clear:
                return True
            remaining = deadline - loop.time()
            if remaining <= 0:
                return False
            await asyncio.sleep(min(self._policy.poll_interval, remaining))

    async def _survey(self) -> _Survey:
        records = await asyncio.to_thread(self._table.snapshot)
        return self._classify(records)

    def _launches_profile(self, record: ProcessRecord) -> bool:
        command = record.command
        return any(
            command.endswith(argument) or f"{argument} " in command
            for argument in self._profile_arguments
        )

    def _classify(self, records: Sequence[ProcessRecord]) -> _Survey:
        live = {record.pid: record for record in records if not record.defunct}
        children: dict[int, list[int]] = defaultdict(list)
        for record in live.values():
            children[record.parent_pid].append(record.pid)
        owner = self._owner_pid()

        roots: list[int] = []
        for record in live.values():
            if not self._launches_profile(record):
                continue
            lineage = self._lineage_below_owner(record, live, owner)
            if lineage is None:
                continue
            for ancestor in lineage:
                self._members[ancestor.pid] = ancestor.started
            roots.append(record.pid)
        roots.extend(
            pid
            for pid, started in self._members.items()
            if pid in live and live[pid].started == started
        )

        pending = list(roots)
        visited: set[int] = set()
        while pending:
            pid = pending.pop()
            if pid in visited:
                continue
            visited.add(pid)
            self._members[pid] = live[pid].started
            pending.extend(children[pid])

        members = tuple(
            live[pid]
            for pid, started in self._members.items()
            if pid in live and live[pid].started == started
        )
        member_pids = {record.pid for record in members}
        strangers = tuple(
            record
            for record in live.values()
            if record.pid not in member_pids and self._launches_profile(record)
        )
        return _Survey(members, strangers)

    @staticmethod
    def _lineage_below_owner(
        record: ProcessRecord, live: dict[int, ProcessRecord], owner: int
    ) -> list[ProcessRecord] | None:
        lineage: list[ProcessRecord] = []
        parent_pid = record.parent_pid
        for _depth in range(_MAX_LINEAGE_DEPTH):
            if parent_pid == owner:
                return lineage
            parent = live.get(parent_pid)
            if parent is None:
                return None
            lineage.append(parent)
            parent_pid = parent.parent_pid
        return None


def launched_profile(
    table: ProcessTable, parent_pid: int, executable: str
) -> Path | None:
    live = {record.pid: record for record in table.snapshot() if not record.defunct}
    children: dict[int, list[int]] = defaultdict(list)
    for record in live.values():
        children[record.parent_pid].append(record.pid)
    executables = frozenset((executable, os.path.realpath(executable)))
    pending = deque(children[parent_pid])
    visited: set[int] = set()
    while pending:
        pid = pending.popleft()
        if pid in visited:
            continue
        visited.add(pid)
        record = live[pid]
        tokens = record.command.split()
        if (
            BrowserProcesses._is_pinned_browser(record, executables)
            and "-contentproc" not in tokens
            and "-profile" in tokens[:-1]
        ):
            return Path(tokens[tokens.index("-profile") + 1])
        pending.extend(children[pid])
    return None


def _as_exception(error: BaseException | None) -> Exception | None:
    return error if isinstance(error, Exception) else None
