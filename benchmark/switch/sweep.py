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

STALE_ROOT_AGE_SECONDS: Final = 24 * 60 * 60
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


def stale_roots(
    directory: Path,
    now: float,
    commands: Sequence[str],
    minimum_age: float = STALE_ROOT_AGE_SECONDS,
) -> list[Path]:
    found = []
    for path in sorted(directory.glob(f"{ROOT_PREFIX}*")):
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue
        if path.is_symlink() or not path.is_dir() or info.st_uid != os.getuid():
            continue
        if now - info.st_mtime < minimum_age:
            continue
        names = {str(path), str(path.resolve())}
        if any(name in command for command in commands for name in names):
            continue
        if live_socket(path):
            continue
        found.append(path)
    return found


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
