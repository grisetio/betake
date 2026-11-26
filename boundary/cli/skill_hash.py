from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Final

from .broker import FakeBroker
from .cases import Step
from .run import SEARCH_PATH, SKILL_HASH_HEX

ARGUMENTS: Final = ("tab", "list")
TIMEOUT_SECONDS: Final = 10.0
USAGE: Final = "usage: python -m boundary.cli.skill_hash BINARY SKILL_FILE"


def file_hash(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()[:SKILL_HASH_HEX]


def sent_hash(executable: Path) -> str | None:
    with tempfile.TemporaryDirectory(prefix="betake-skill-hash-") as scratch:
        socket_path = Path(scratch) / "broker.sock"
        home = Path(scratch) / "home"
        home.mkdir()
        hello = Step(receive=None, send=(), chunks=(), hang=False)
        with FakeBroker(socket_path, ((hello,),), TIMEOUT_SECONDS) as broker:
            subprocess.run(
                [str(executable), *ARGUMENTS],
                env={
                    "PATH": SEARCH_PATH,
                    "HOME": str(home),
                    "BETAKE_SOCKET_PATH": str(socket_path),
                },
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=TIMEOUT_SECONDS,
                check=False,
            )
    return _hello_hash(broker.connections)


def _hello_hash(connections: list[list[bytes | str]]) -> str | None:
    hello = next(
        (
            message
            for messages in connections
            for message in messages
            if isinstance(message, bytes)
        ),
        None,
    )
    if hello is None:
        return None
    try:
        frame = json.loads(hello)
    except ValueError:
        return None
    if not isinstance(frame, dict) or frame.get("type") != "hello":
        return None
    named = frame.get("skill_hash")
    return named if isinstance(named, str) else None


def mismatch(executable: Path, skill: Path) -> str | None:
    expected = file_hash(skill)
    sent = sent_hash(executable)
    if sent is None:
        return (
            f"package: {executable} sent no hello with a skill_hash to the broker "
            "that BETAKE_SOCKET_PATH named"
        )
    if sent != expected:
        return (
            f"package: {executable} sends skill_hash {sent} in its hello, and "
            f"{skill} hashes to {expected}; build both from the one render_skill "
            "in crates/betake-cli"
        )
    return None


def main(arguments: list[str]) -> int:
    if len(arguments) != 2:
        print(USAGE, file=sys.stderr)
        return 2
    problem = mismatch(Path(arguments[0]), Path(arguments[1]))
    if problem is not None:
        print(problem, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
