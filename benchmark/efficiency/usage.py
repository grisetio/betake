from __future__ import annotations

import ctypes
import ctypes.util
import subprocess
import sys
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

RUSAGE_INFO_V2 = 2


@dataclass(frozen=True)
class ProcessRecord:
    pid: int
    parent_pid: int
    started: str
    command: str
    defunct: bool = False


class _RusageInfoV2(ctypes.Structure):
    _fields_ = [
        ("ri_uuid", ctypes.c_uint8 * 16),
        ("ri_user_time", ctypes.c_uint64),
        ("ri_system_time", ctypes.c_uint64),
        ("ri_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_interrupt_wkups", ctypes.c_uint64),
        ("ri_pageins", ctypes.c_uint64),
        ("ri_wired_size", ctypes.c_uint64),
        ("ri_resident_size", ctypes.c_uint64),
        ("ri_phys_footprint", ctypes.c_uint64),
        ("ri_proc_start_abstime", ctypes.c_uint64),
        ("ri_proc_exit_abstime", ctypes.c_uint64),
        ("ri_child_user_time", ctypes.c_uint64),
        ("ri_child_system_time", ctypes.c_uint64),
        ("ri_child_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_child_interrupt_wkups", ctypes.c_uint64),
        ("ri_child_pageins", ctypes.c_uint64),
        ("ri_child_elapsed_abstime", ctypes.c_uint64),
        ("ri_diskio_bytesread", ctypes.c_uint64),
        ("ri_diskio_byteswritten", ctypes.c_uint64),
    ]


class _TimebaseInfo(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


@dataclass(frozen=True)
class ProcessUsage:
    pid: int
    phys_footprint_bytes: int
    resident_bytes: int
    cpu_seconds: float


@dataclass(frozen=True)
class TreeUsage:
    processes: tuple[ProcessUsage, ...]

    @property
    def phys_footprint_bytes(self) -> int:
        return sum(process.phys_footprint_bytes for process in self.processes)

    @property
    def resident_bytes(self) -> int:
        return sum(process.resident_bytes for process in self.processes)

    def cpu_seconds_by_pid(self) -> dict[int, float]:
        return {process.pid: process.cpu_seconds for process in self.processes}


def parse_process_list(output: str) -> tuple[ProcessRecord, ...]:
    records: list[ProcessRecord] = []
    for line in output.splitlines():
        fields = line.split(None, 2)
        if len(fields) < 3:
            continue
        try:
            pid, parent_pid = int(fields[0]), int(fields[1])
        except ValueError:
            continue
        records.append(ProcessRecord(pid, parent_pid, "", fields[2]))
    return tuple(records)


def process_records() -> tuple[ProcessRecord, ...]:
    completed = subprocess.run(
        ["ps", "-axwwo", "pid=,ppid=,command="],
        check=True,
        capture_output=True,
        text=True,
        timeout=10,
    )
    return parse_process_list(completed.stdout)


def descendants(records: Sequence[ProcessRecord], root_pid: int) -> set[int]:
    children: dict[int, list[int]] = {}
    for record in records:
        children.setdefault(record.parent_pid, []).append(record.pid)
    found: set[int] = set()
    pending = [root_pid]
    while pending:
        for child in children.get(pending.pop(), ()):
            if child not in found:
                found.add(child)
                pending.append(child)
    return found


def browser_pids(
    records: Sequence[ProcessRecord], root_pid: int, browser_dir: Path
) -> tuple[int, ...]:
    prefixes = tuple({f"{browser_dir}/", f"{browser_dir.resolve()}/"})
    family = descendants(records, root_pid)
    return tuple(
        sorted(
            record.pid
            for record in records
            if record.pid in family
            and not record.defunct
            and record.command.startswith(prefixes)
        )
    )


def cpu_percent(
    before: Mapping[int, float],
    after: Mapping[int, float],
    window_seconds: float,
) -> float:
    if window_seconds <= 0:
        raise ValueError("the idle window must be positive")
    consumed = 0.0
    for pid in set(before) | set(after):
        consumed += max(
            0.0, after.get(pid, before.get(pid, 0.0)) - before.get(pid, 0.0)
        )
    return round(100 * consumed / window_seconds, 2)


class MacUsageReader:
    def __init__(self) -> None:
        if sys.platform != "darwin":
            raise RuntimeError("process usage is read through macOS proc_pid_rusage")
        libc = ctypes.CDLL(ctypes.util.find_library("c"), use_errno=True)
        self._rusage: Callable[..., int] = libc.proc_pid_rusage
        timebase = _TimebaseInfo()
        if libc.mach_timebase_info(ctypes.byref(timebase)) != 0:
            raise RuntimeError("mach_timebase_info failed")
        self._seconds_per_tick = timebase.numer / timebase.denom / 1e9

    def read(self, pid: int) -> ProcessUsage | None:
        info = _RusageInfoV2()
        if self._rusage(pid, RUSAGE_INFO_V2, ctypes.byref(info)) != 0:
            return None
        return ProcessUsage(
            pid=pid,
            phys_footprint_bytes=info.ri_phys_footprint,
            resident_bytes=info.ri_resident_size,
            cpu_seconds=(info.ri_user_time + info.ri_system_time)
            * self._seconds_per_tick,
        )

    def read_tree(self, pids: Iterable[int]) -> TreeUsage:
        readings = (self.read(pid) for pid in pids)
        return TreeUsage(tuple(usage for usage in readings if usage is not None))
