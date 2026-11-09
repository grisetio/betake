from __future__ import annotations

import os
import signal
import subprocess
import time
from collections.abc import Callable, Collection, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final

PROCESS_TABLE: Final = ("/bin/ps", "-axww", "-o", "pid=,ppid=,stat=,command=")
WORKING_DIRECTORIES: Final = ("/usr/sbin/lsof", "-nP", "-a", "-d", "cwd", "-F", "pn")
REAP_ROUNDS: Final = 50
REAP_PAUSE_SECONDS: Final = 0.05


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
) -> set[int]:
    marks = {str(path) for path in paths} | {os.path.realpath(path) for path in paths}
    killed: set[int] = set()
    for _round in range(rounds):
        stopped: set[int] = set()
        while True:
            found = doomed(set(roots) | killed | stopped, marks, table()) - stopped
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
