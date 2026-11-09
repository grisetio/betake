from __future__ import annotations

import os
import socket
import subprocess
import tempfile
import time
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Final

from benchmark.broker import ROOT_PREFIX, remove_root
from benchmark.switch.reaper import marked_processes
from benchmark.switch.sandbox import MARK_PREFIX, SandboxMark

STALE_ROOT_AGE_SECONDS: Final = 24 * 60 * 60
SCRATCH_PREFIX: Final = "lw381-"
ROOT_PREFIXES: Final = (ROOT_PREFIX, SCRATCH_PREFIX)
PROCESS_LIST: Final = ("/bin/ps", "-axww", "-o", "command=")


def process_commands() -> list[str]:
    completed = subprocess.run(
        PROCESS_LIST, capture_output=True, text=True, check=False
    )
    return completed.stdout.splitlines()


def live_socket(root: Path) -> bool:
    for path in root.rglob("*"):
        if not path.is_socket():
            continue
        probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            probe.connect(str(path))
        except (FileNotFoundError, ConnectionRefusedError):
            continue
        except OSError:
            return True
        finally:
            probe.close()
        return True
    return False


def owned_roots(directory: Path) -> list[tuple[Path, float]]:
    found = []
    for prefix in ROOT_PREFIXES:
        for path in sorted(directory.glob(f"{prefix}*")):
            try:
                info = path.lstat()
            except FileNotFoundError:
                continue
            if path.is_symlink() or not path.is_dir() or info.st_uid != os.getuid():
                continue
            found.append((path, info.st_mtime))
    return found


def marks_in(paths: Sequence[Path]) -> list[SandboxMark]:
    return [SandboxMark(path) for path in paths if path.name.startswith(MARK_PREFIX)]


def in_use(path: Path, commands: Sequence[str]) -> bool:
    names = {str(path), str(path.resolve())}
    if any(name in command for command in commands for name in names):
        return True
    return live_socket(path) or bool(marked_processes(marks_in([path])))


def stale_roots(
    directory: Path,
    now: float,
    commands: Sequence[str],
    minimum_age: float = STALE_ROOT_AGE_SECONDS,
) -> list[Path]:
    return [
        path
        for path, modified in owned_roots(directory)
        if now - modified >= minimum_age and not in_use(path, commands)
    ]


def live_roots(directory: Path, commands: Sequence[str]) -> list[Path]:
    return [
        path for path, _modified in owned_roots(directory) if in_use(path, commands)
    ]


def sweep_stale_roots(
    directory: Path | None = None,
    now: Callable[[], float] = time.time,
    commands: Callable[[], Sequence[str]] = process_commands,
) -> list[Path]:
    swept = stale_roots(
        Path(tempfile.gettempdir()) if directory is None else directory,
        now(),
        commands(),
    )
    for path in swept:
        remove_root(path)
    return swept
