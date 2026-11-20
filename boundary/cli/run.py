from __future__ import annotations

import difflib
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from .broker import REQUEST_ID, FakeBroker, refuse_at
from .cases import (
    SKILL_PATH,
    STREAMS,
    TIMED_OUT,
    Case,
    Fixture,
    expected_received,
    received_lines,
)

BINARY_VARIABLE: Final = "BETAKE_BIN"
SOCKET_VARIABLE: Final = "BETAKE_SOCKET_PATH"
SEARCH_PATH: Final = "/usr/bin:/bin"
SOCKET: Final = "<socket>"
FILES: Final = "<files>"
SKILL_HASH: Final = "<skill-hash>"
SKILL_HASH_HEX: Final = 16
SHOWN_DIFF_LINES: Final = 12
SHELL: Final = "/bin/sh"
GENERATED_REQUEST_ID: Final = re.compile(
    r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
)
REDIRECTIONS: Final = {"stdout": "1>&-", "stderr": "2>&-"}


class BinaryMissing(RuntimeError):
    pass


def binary() -> Path:
    named = os.environ.get(BINARY_VARIABLE)
    if named:
        return Path(named).absolute()
    entry_point = Path(sys.executable).parent / "betake"
    if not entry_point.is_file():
        raise BinaryMissing(
            f"{BINARY_VARIABLE} is unset and the project's betake is not at "
            f"{entry_point}; set {BINARY_VARIABLE} or run through devenv shell -- uv run"
        )
    return entry_point


def skill_hash() -> str:
    return hashlib.sha256(SKILL_PATH.read_bytes()).hexdigest()[:SKILL_HASH_HEX]


@dataclass(frozen=True)
class Outcome:
    exit: int | str
    stdout: bytes
    stderr: bytes
    connections: tuple[tuple[str, ...], ...]


@dataclass(frozen=True)
class Places:
    root: Path
    home: Path
    files: Path
    socket: Path

    @classmethod
    def under(cls, root: Path) -> Places:
        resolved = root.resolve()
        return cls(
            resolved, resolved / "home", resolved / "files", resolved / "broker.sock"
        )

    def substituted(self, text: str) -> str:
        return text.replace(SOCKET, str(self.socket)).replace(FILES, str(self.files))


def environment(case: Case, places: Places) -> dict[str, str]:
    built = {
        "PATH": SEARCH_PATH,
        "HOME": str(places.home),
        SOCKET_VARIABLE: SOCKET,
    }
    for name, value in case.env.items():
        if value is None:
            built.pop(name, None)
        else:
            built[name] = value
    return {name: places.substituted(value) for name, value in built.items()}


def make_fixture(root: Path, path: str, fixture: Fixture) -> None:
    target = root / path
    target.parent.mkdir(parents=True, exist_ok=True)
    if fixture.text is not None:
        target.write_text(fixture.text, encoding="utf-8")
    elif fixture.data is not None:
        target.write_bytes(fixture.data)
    elif fixture.size is not None:
        with target.open("wb") as handle:
            handle.truncate(fixture.size)
    elif fixture.kind == "directory":
        target.mkdir(exist_ok=True)
    elif fixture.kind == "fifo":
        os.mkfifo(target)
    elif fixture.symlink is not None:
        target.symlink_to(fixture.symlink)


def command(case: Case, executable: Path, places: Places) -> list[str]:
    program = str(executable)
    if case.program is not None:
        sibling = executable.parent / case.program
        if sibling.is_file():
            program = str(sibling)
        else:
            named = places.root / "bin" / case.program
            named.parent.mkdir(exist_ok=True)
            named.symlink_to(executable.resolve())
            program = str(named)
    arguments = [program, *(places.substituted(arg) for arg in case.args)]
    closed = [
        REDIRECTIONS[stream] for stream in STREAMS if case.streams[stream] == "closed"
    ]
    if not closed:
        return arguments
    return [SHELL, "-c", f'exec "$0" "$@" {" ".join(closed)}', *arguments]


def _destination(mode: str) -> int:
    return subprocess.DEVNULL if mode == "devnull" else subprocess.PIPE


def _run_binary(
    case: Case, arguments: list[str], places: Places
) -> tuple[int | str, bytes, bytes]:
    with subprocess.Popen(
        arguments,
        stdin=subprocess.PIPE,
        stdout=_destination(case.streams["stdout"]),
        stderr=_destination(case.streams["stderr"]),
        env=environment(case, places),
        cwd=places.files,
    ) as process:
        try:
            stdout, stderr = process.communicate(case.stdin, timeout=case.timeout)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate()
            return TIMED_OUT, stdout or b"", stderr or b""
    status: int | str = (
        process.returncode
        if process.returncode >= 0
        else f"signal {-process.returncode}"
    )
    return status, stdout or b"", stderr or b""


def _request_ids(connections: Sequence[Sequence[bytes | str]]) -> list[str]:
    found: list[str] = []
    for messages in connections:
        for message in messages:
            if not isinstance(message, bytes):
                continue
            try:
                named = json.loads(message).get("request_id")
            except (ValueError, AttributeError):
                continue
            if isinstance(named, str) and GENERATED_REQUEST_ID.fullmatch(named):
                found.append(named)
    return found


def _replaced(text: str, replacements: Mapping[str, str]) -> str:
    for actual in sorted(replacements, key=len, reverse=True):
        text = text.replace(actual, replacements[actual])
    return text


def run(case: Case, executable: Path) -> Outcome:
    with tempfile.TemporaryDirectory(prefix="betake-boundary-") as scratch:
        places = Places.under(Path(scratch))
        places.home.mkdir()
        places.files.mkdir()
        for path, fixture in case.files.items():
            make_fixture(places.files, path, fixture)
        arguments = command(case, executable, places)
        if case.socket == "listening":
            with FakeBroker(places.socket, case.connections, case.timeout) as broker:
                status, stdout, stderr = _run_binary(case, arguments, places)
            connections = [list(messages) for messages in broker.connections]
        else:
            if case.socket == "refusing":
                refuse_at(places.socket)
            status, stdout, stderr = _run_binary(case, arguments, places)
            connections = []
    paths = {
        str(places.socket): SOCKET,
        str(places.files): FILES,
        scratch.rstrip("/") + "/files": FILES,
        scratch.rstrip("/") + "/broker.sock": SOCKET,
    }
    request_ids = dict.fromkeys(_request_ids(connections), REQUEST_ID)
    in_messages = {**paths, **request_ids, skill_hash(): SKILL_HASH}
    in_streams = {**paths, **request_ids}
    return Outcome(
        status,
        _replaced(stdout.decode("latin-1"), in_streams).encode("latin-1"),
        _replaced(stderr.decode("latin-1"), in_streams).encode("latin-1"),
        tuple(
            tuple(
                _replaced(message.decode("utf-8", "backslashreplace"), in_messages)
                if isinstance(message, bytes)
                else message
                for message in messages
            )
            for messages in connections
        ),
    )


def _shown_lines(data: bytes) -> list[str]:
    text = data.decode("utf-8", errors="backslashreplace")
    return [
        json.dumps(line, ensure_ascii=False)[1:-1] + "\n"
        for line in text.splitlines(keepends=True)
    ]


def _diff(part: str, expected: list[str], actual: list[str]) -> str:
    lines = [line.rstrip("\n") for line in difflib.unified_diff(expected, actual, n=1)][
        2:
    ]
    hidden = len(lines) - SHOWN_DIFF_LINES
    shown = lines[:SHOWN_DIFF_LINES]
    if hidden > 0:
        shown.append(f"... {hidden} more diff lines")
    return "\n".join([f"{part} differs (- expected, + actual):", *shown])


def differences(case: Case, outcome: Outcome) -> list[str]:
    found: list[str] = []
    if outcome.exit != case.exit:
        found.append(f"exit: expected {case.exit}, got {outcome.exit}")
    for stream in STREAMS:
        expected = case.expected(stream)
        actual = outcome.stdout if stream == "stdout" else outcome.stderr
        if actual != expected:
            found.append(_diff(stream, _shown_lines(expected), _shown_lines(actual)))
    expected_messages = expected_received(case)
    actual_messages = received_lines(outcome.connections)
    if actual_messages != expected_messages:
        found.append(
            _diff("frames sent to the broker", expected_messages, actual_messages)
        )
    return found


def failure(case: Case, outcome: Outcome, executable: Path) -> str | None:
    found = differences(case, outcome)
    if not found:
        return None
    return "\n".join([f"case {case.name} fails on {executable}:", *found])
