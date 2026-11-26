from __future__ import annotations

import os
import plistlib
import re
import subprocess
import time
from collections.abc import Iterator, Sequence
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

from benchmark.efficiency.usage import ProcessRecord, descendants, process_records

LOAD_SETTLE_SECONDS: Final = 5.0
MEMORY_AFTER_SECONDS: Final = 10.0
MEMORY_SAMPLES: Final = 3
MEMORY_INTERVAL_SECONDS: Final = 1.0
IDLE_WINDOW_SECONDS: Final = 10.0
READY_PAGE: Final = "ready.html"
READY_REPORT: Final = "ready"
CONDITION_PATTERN: Final = "Nightly|camoufox|firefox"
SHARED_APPS: Final = ("T3 Code", "Zen", "/.local/share/betake/profile")
BROWSER_EXECUTABLE: Final = re.compile(
    r"\.app/Contents/MacOS/(firefox|camoufox|plugin-container)$"
)
QUIET_CLEAR_SECONDS: Final = 30.0
QUIET_POLL_SECONDS: Final = 5.0
QUIET_LIMIT_SECONDS: Final = 1800.0
IOREG: Final = "/usr/sbin/ioreg"
DISPLAY_COPROCESSORS_COMMAND: Final = (
    IOREG,
    "-a",
    "-r",
    "-c",
    "AppleDCPExpert",
    "-d",
    "1",
)
DISPLAY_COPROCESSOR_OFF: Final = 0


def displays_asleep(ioreg_plist: bytes) -> bool:
    if not ioreg_plist.strip():
        return False
    coprocessors = plistlib.loads(ioreg_plist)
    states = [coprocessor.get("DCPPowerState") for coprocessor in coprocessors]
    return bool(states) and all(state == DISPLAY_COPROCESSOR_OFF for state in states)


def read_displays_asleep() -> bool:
    completed = subprocess.run(
        DISPLAY_COPROCESSORS_COMMAND, capture_output=True, check=False
    )
    return completed.returncode == 0 and displays_asleep(completed.stdout)


def interleaved(names: Sequence[str], rounds: int) -> Iterator[tuple[int, str]]:
    for round_index in range(rounds):
        offset = round_index % len(names)
        for name in (*names[offset:], *names[:offset]):
            yield round_index, name


def other_browsers(
    records: Sequence[ProcessRecord], own_pid: int, own_markers: Sequence[str]
) -> list[str]:
    excluded = {own_pid} | descendants(records, own_pid)
    for record in records:
        if any(marker in record.command for marker in SHARED_APPS):
            excluded |= {record.pid} | descendants(records, record.pid)
    return [
        f"{record.pid} {record.command}"
        for record in records
        if record.pid not in excluded
        and BROWSER_EXECUTABLE.search(record.command.split(" -", 1)[0].strip())
        and not any(marker in record.command for marker in own_markers)
    ]


def output(*command: str) -> str:
    completed = subprocess.run(command, capture_output=True, text=True, check=False)
    return completed.stdout.strip()


def wait_for_quiet(limit: float) -> float:
    own = (str(Path.cwd()),)
    started = time.monotonic()
    clear_since: float | None = None
    while time.monotonic() - started < limit:
        if other_browsers(process_records(), os.getpid(), own):
            clear_since = None
        elif clear_since is None:
            clear_since = time.monotonic()
        elif time.monotonic() - clear_since >= QUIET_CLEAR_SECONDS:
            break
        time.sleep(QUIET_POLL_SECONDS)
    return round(time.monotonic() - started, 1)


def conditions(quiet_limit: float = QUIET_LIMIT_SECONDS) -> dict[str, object]:
    waited = wait_for_quiet(quiet_limit)
    return {
        "waited_seconds": waited,
        "at": datetime.now(UTC).isoformat(timespec="seconds"),
        "uptime": output("/usr/bin/uptime"),
        "browsers": output("/usr/bin/pgrep", "-fl", CONDITION_PATTERN).splitlines(),
        "displays_asleep": read_displays_asleep(),
    }
