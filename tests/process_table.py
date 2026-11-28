from __future__ import annotations

import os
import subprocess
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Final

PROCESS_COLUMNS: Final = "pid=,ppid=,lstart=,command="
RECORD_COLUMNS: Final = "pid=,ppid=,command="
STATE_COLUMNS: Final = "pid=,stat="
START_FIELDS: Final = 5
PS_TIMEOUT_SECONDS: Final = 10


@dataclass(frozen=True)
class ProcessRecord:
    pid: int
    parent_pid: int
    started: str
    command: str
    defunct: bool = False


def start_time_stable_environment(environment: Mapping[str, str]) -> dict[str, str]:
    stable = dict(environment)
    every_category = stable.pop("LC_ALL", "")
    if every_category:
        stable["LC_CTYPE"] = every_category
    stable["LC_TIME"] = "C"
    return stable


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
        fields = line.split(None, 2 + START_FIELDS)
        if len(fields) < 3 + START_FIELDS:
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
                started=" ".join(fields[2 : 2 + START_FIELDS]),
                command=fields[2 + START_FIELDS],
                defunct=state_by_pid.get(pid, "").startswith("Z"),
            )
        )
    return records


def _ps(columns: str) -> str:
    return subprocess.run(
        ["ps", "-axwwo", columns],
        check=True,
        capture_output=True,
        text=True,
        timeout=PS_TIMEOUT_SECONDS,
        env=start_time_stable_environment(os.environ),
    ).stdout


def process_snapshot() -> list[ProcessRecord]:
    listing = _ps(PROCESS_COLUMNS)
    return parse_process_table(listing, _ps(STATE_COLUMNS))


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
    return parse_process_list(_ps(RECORD_COLUMNS))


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
