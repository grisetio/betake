from __future__ import annotations

import ctypes
import os
import platform
import signal
import subprocess
import time
from collections.abc import Callable, Collection, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from benchmark.switch.safety import SafetyError
from benchmark.switch.sandbox import SandboxMark

PROCESS_TABLE: Final = ("/bin/ps", "-axww", "-o", "pid=,ppid=,stat=,command=")
WORKING_DIRECTORIES: Final = ("/usr/sbin/lsof", "-nP", "-a", "-d", "cwd", "-F", "pn")
REAP_ROUNDS: Final = 50
REAP_PAUSE_SECONDS: Final = 0.05
SANDBOX_LIBRARY: Final = "/usr/lib/libSystem.B.dylib"
SANDBOX_FILTER_NONE: Final = 0
SANDBOX_FILTER_PATH: Final = 1
SANDBOX_CHECK_NO_REPORT: Final = 0x40000000
SANDBOX_READ: Final = b"file-read-data"
ARM64_VARIADIC_PADDING: Final = 5
SANDBOX_ALLOWED: Final = 0
SANDBOX_DENIED: Final = 1


@dataclass(frozen=True)
class Process:
    pid: int
    parent: int
    zombie: bool
    command: str
    cwd: str = ""


def _working_directories() -> dict[int, str]:
    if not Path(WORKING_DIRECTORIES[0]).is_file():
        return {}
    completed = subprocess.run(
        WORKING_DIRECTORIES, capture_output=True, text=True, check=False
    )
    found: dict[int, str] = {}
    pid = None
    for line in completed.stdout.splitlines():
        if line.startswith("p") and line[1:].isdigit():
            pid = int(line[1:])
        elif line.startswith("n") and pid is not None:
            found[pid] = line[1:]
    return found


def process_table() -> list[Process]:
    completed = subprocess.run(
        PROCESS_TABLE, capture_output=True, text=True, check=False
    )
    directories = _working_directories()
    table = []
    for line in completed.stdout.splitlines():
        fields = line.split(None, 3)
        if len(fields) < 3 or not fields[0].isdigit() or not fields[1].isdigit():
            continue
        pid = int(fields[0])
        table.append(
            Process(
                pid,
                int(fields[1]),
                fields[2].startswith("Z"),
                fields[3] if len(fields) > 3 else "",
                directories.get(pid, ""),
            )
        )
    return table


def _own_processes() -> list[int]:
    completed = subprocess.run(
        ("/bin/ps", "-U", str(os.getuid()), "-o", "pid="),
        capture_output=True,
        text=True,
        check=False,
    )
    return [int(line) for line in completed.stdout.split() if line.isdigit()]


@dataclass(frozen=True)
class SandboxCheck:
    sandboxed: Callable[..., int]
    reads: Callable[..., int]
    padding: tuple[None, ...]

    @classmethod
    def load(cls) -> SandboxCheck | None:
        padding = ARM64_VARIADIC_PADDING if platform.machine() == "arm64" else 0
        try:
            symbol = ("sandbox_check", ctypes.CDLL(SANDBOX_LIBRARY))
            sandboxed = ctypes.CFUNCTYPE(
                ctypes.c_int, ctypes.c_int, ctypes.c_char_p, ctypes.c_int
            )(symbol)
            reads = ctypes.CFUNCTYPE(
                ctypes.c_int,
                ctypes.c_int,
                ctypes.c_char_p,
                ctypes.c_int,
                *([ctypes.c_void_p] * padding),
                ctypes.c_char_p,
            )(symbol)
        except (OSError, AttributeError):
            return None
        return cls(sandboxed, reads, (None,) * padding)

    def _read(self, pid: int, path: Path) -> int:
        return self.reads(
            pid,
            SANDBOX_READ,
            SANDBOX_FILTER_PATH | SANDBOX_CHECK_NO_REPORT,
            *self.padding,
            str(path).encode(),
        )

    def confined_by(self, pid: int, mark: SandboxMark) -> bool:
        return (
            self.sandboxed(pid, None, SANDBOX_FILTER_NONE) == 1
            and self._read(pid, mark.marker) == SANDBOX_ALLOWED
            and self._read(pid, mark.decoy) == SANDBOX_DENIED
        )


def marked_processes(
    marks: Collection[SandboxMark],
    processes: Callable[[], Sequence[int]] = _own_processes,
) -> set[int]:
    present = [mark for mark in marks if mark.marker.is_file() and mark.decoy.is_file()]
    if not present:
        return set()
    check = SandboxCheck.load()
    if check is None:
        raise SafetyError("this Mac cannot tell which processes a sandbox confines")
    return {
        pid
        for pid in processes()
        if any(check.confined_by(pid, mark) for mark in present)
    } - _own_line()


def _own_line() -> set[int]:
    return {os.getpid(), os.getppid()}


def _marked(process: Process, paths: Collection[str]) -> bool:
    return any(
        path in process.command
        or process.cwd == path
        or process.cwd.startswith(path.rstrip("/") + "/")
        for path in paths
    )


def doomed(
    roots: Collection[int], paths: Collection[str], table: Sequence[Process]
) -> set[int]:
    live = {process.pid: process for process in table if not process.zombie}
    found = {pid for pid in roots if pid in live}
    found |= {process.pid for process in live.values() if _marked(process, paths)}
    grew = True
    while grew:
        children = {
            process.pid for process in live.values() if process.parent in found
        } - found
        found |= children
        grew = bool(children)
    return found - _own_line()


def _signal(pid: int, number: int) -> None:
    try:
        os.kill(pid, number)
    except (ProcessLookupError, PermissionError):
        pass


def reap(
    roots: Collection[int],
    paths: Collection[Path],
    table: Callable[[], Sequence[Process]] = process_table,
    rounds: int = REAP_ROUNDS,
    marks: Collection[SandboxMark] = (),
) -> set[int]:
    names = {str(path) for path in paths} | {os.path.realpath(path) for path in paths}
    killed: set[int] = set()
    for _round in range(rounds):
        stopped: set[int] = set()
        while True:
            confined = marked_processes(marks)
            found = (
                doomed(set(roots) | killed | stopped | confined, names, table())
                - stopped
            )
            if not found:
                break
            for pid in found:
                _signal(pid, signal.SIGSTOP)
            stopped |= found
        if not stopped:
            return killed
        for pid in stopped:
            _signal(pid, signal.SIGKILL)
        killed |= stopped
        time.sleep(REAP_PAUSE_SECONDS)
    return killed


def kill_group(pid: int | None) -> None:
    if pid is None:
        return
    try:
        os.killpg(pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass
