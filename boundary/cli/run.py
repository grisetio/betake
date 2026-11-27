from __future__ import annotations

import difflib
import hashlib
import json
import os
import re
import subprocess
import tempfile
import threading
import tty
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final, cast

from .broker import REQUEST_ID, FakeBroker, refuse_at
from .cases import (
    SKILL_PATH,
    STREAMS,
    TIMED_OUT,
    Case,
    Fixture,
    frame_text,
    received_lines,
)

BINARY_VARIABLE: Final = "BETAKE_BIN"
SOCKET_VARIABLE: Final = "BETAKE_SOCKET_PATH"
SEARCH_PATH: Final = "/usr/bin:/bin"
SOCKET: Final = "<socket>"
FILES: Final = "<files>"
SKILL_HASH: Final = "<skill-hash>"
NO_REQUEST_ID: Final = "(no canonical UUIDv4 request id was sent)"
SKILL_HASH_HEX: Final = 16
SHOWN_DIFF_LINES: Final = 12
SHELL: Final = "/bin/sh"
GENERATED_REQUEST_ID: Final = re.compile(
    r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
)
REDIRECTIONS: Final = {"stdout": "1>&-", "stderr": "2>&-"}
TERMINAL_READ_BYTES: Final = 65536


class BinaryMissing(RuntimeError):
    pass


def binary() -> Path:
    named = os.environ.get(BINARY_VARIABLE)
    if not named:
        raise BinaryMissing(
            f"{BINARY_VARIABLE} is unset; run devenv shell -- ci/tier1 boundary, "
            f"which builds betake with cargo, or set {BINARY_VARIABLE} to a betake binary"
        )
    return Path(named).absolute()


def skill_hash() -> str:
    return hashlib.sha256(SKILL_PATH.read_bytes()).hexdigest()[:SKILL_HASH_HEX]


@dataclass(frozen=True)
class Outcome:
    exit: int | str
    stdout: bytes
    stderr: bytes
    connections: tuple[tuple[str, ...], ...]
    values: Mapping[str, str]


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
            resolved = executable.resolve()
            resolved_sibling = resolved.parent / case.program
            if resolved_sibling.is_file():
                program = str(resolved_sibling)
            else:
                named = places.root / "bin" / case.program
                named.parent.mkdir(exist_ok=True)
                named.symlink_to(resolved)
                program = str(named)
    arguments = [program, *(places.substituted(arg) for arg in case.args)]
    closed = [
        REDIRECTIONS[stream] for stream in STREAMS if case.streams[stream] == "closed"
    ]
    if not closed:
        return arguments
    return [SHELL, "-c", f'exec "$0" "$@" {" ".join(closed)}', *arguments]


def _destination(mode: str, opened: list[int]) -> int:
    if mode == "devnull":
        return subprocess.DEVNULL
    if mode == "broken":
        reading, writing = os.pipe()
        os.close(reading)
        opened.append(writing)
        return writing
    return subprocess.PIPE


def _drain(descriptor: int, into: bytearray) -> None:
    while True:
        try:
            data = os.read(descriptor, TERMINAL_READ_BYTES)
        except OSError:
            return
        if not data:
            return
        into.extend(data)


def _run_binary(
    case: Case,
    arguments: list[str],
    places: Places,
    hanging: threading.Event | None = None,
) -> tuple[int | str, bytes, bytes]:
    opened: list[int] = []
    terminal_output = bytearray()
    terminal: int | None = None
    stdin: int = subprocess.PIPE
    stdout = _destination(case.streams["stdout"], opened)
    if case.terminal:
        terminal, follower = os.openpty()
        tty.setraw(follower)
        opened.append(follower)
        if "stdin" in case.terminal:
            stdin = follower
        if "stdout" in case.terminal:
            stdout = follower
    stderr = _destination(case.streams["stderr"], opened)
    try:
        process = subprocess.Popen(
            arguments,
            stdin=stdin,
            stdout=stdout,
            stderr=stderr,
            env=environment(case, places),
            cwd=places.files,
        )
    finally:
        for descriptor in opened:
            os.close(descriptor)
    reading = (
        None
        if terminal is None
        else threading.Thread(
            target=_drain, args=(terminal, terminal_output), daemon=True
        )
    )
    if reading is not None:
        reading.start()
    with process:
        if (
            case.signal is not None
            and hanging is not None
            and hanging.wait(case.timeout)
        ):
            process.send_signal(case.signal)
        try:
            out, err = process.communicate(
                None if "stdin" in case.terminal else case.stdin,
                timeout=case.timeout,
            )
        except subprocess.TimeoutExpired:
            process.kill()
            out, err = process.communicate()
            status: int | str = TIMED_OUT
        else:
            status = (
                process.returncode
                if process.returncode >= 0
                else f"signal {-process.returncode}"
            )
    if reading is not None and terminal is not None:
        reading.join(case.timeout)
        os.close(terminal)
        if "stdout" in case.terminal:
            out = bytes(terminal_output)
    return status, out or b"", err or b""


def _request_id(connections: Sequence[Sequence[bytes | str]]) -> str | None:
    for messages in connections:
        for message in messages:
            if not isinstance(message, bytes):
                continue
            try:
                frame = json.loads(message)
            except ValueError:
                continue
            if isinstance(frame, dict) and frame.get("type") == "request":
                named = frame.get("request_id")
                return named if isinstance(named, str) else None
    return None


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
                status, stdout, stderr = _run_binary(
                    case, arguments, places, broker.hanging
                )
            connections = [list(messages) for messages in broker.connections]
        else:
            if case.socket == "refusing":
                refuse_at(places.socket)
            status, stdout, stderr = _run_binary(case, arguments, places)
            connections = []
    values = {
        SOCKET: str(places.socket),
        FILES: str(places.files),
        SKILL_HASH: skill_hash(),
    }
    request_id = _request_id(connections)
    if request_id is not None:
        values[REQUEST_ID] = request_id
    return Outcome(
        status,
        stdout,
        stderr,
        tuple(
            tuple(
                message.decode("utf-8", "backslashreplace")
                if isinstance(message, bytes)
                else message
                for message in messages
            )
            for messages in connections
        ),
        values,
    )


def _expanded(value: object, values: Mapping[str, str]) -> object:
    if isinstance(value, str):
        for placeholder, concrete in values.items():
            value = value.replace(placeholder, concrete)
        return value
    if isinstance(value, dict):
        return {key: _expanded(item, values) for key, item in value.items()}
    if isinstance(value, list):
        return [_expanded(item, values) for item in value]
    return value


def _expanded_stream(data: bytes, values: Mapping[str, str]) -> bytes:
    for placeholder, concrete in values.items():
        data = data.replace(placeholder.encode(), concrete.encode())
    return data


def _expected_frames(case: Case, values: Mapping[str, str]) -> list[str]:
    return received_lines(
        tuple(
            tuple(
                "nothing recorded yet"
                if step.receive is None
                else frame_text(
                    cast("dict[str, object]", _expanded(dict(step.receive), values))
                )
                for step in steps
            )
            for steps in case.connections
        )
    )


def recorded(text: str, values: Mapping[str, str]) -> str:
    for placeholder, concrete in sorted(
        values.items(), key=lambda item: len(item[1]), reverse=True
    ):
        if placeholder != REQUEST_ID or GENERATED_REQUEST_ID.fullmatch(concrete):
            text = text.replace(concrete, placeholder)
    return text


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
    values = dict(outcome.values)
    request_id = values.get(REQUEST_ID)
    if request_id is not None and not GENERATED_REQUEST_ID.fullmatch(request_id):
        found.append(f"request id: {request_id!r} is not a canonical UUIDv4")
    if request_id is None or not GENERATED_REQUEST_ID.fullmatch(request_id):
        values[REQUEST_ID] = NO_REQUEST_ID
    for stream in STREAMS:
        expected = _expanded_stream(case.expected(stream), values)
        actual = outcome.stdout if stream == "stdout" else outcome.stderr
        if actual != expected:
            found.append(_diff(stream, _shown_lines(expected), _shown_lines(actual)))
    expected_messages = _expected_frames(case, values)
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
    pins = "" if case.issue is None else f" (it pins the Python bug in #{case.issue})"
    return "\n".join([f"case {case.name}{pins} fails on {executable}:", *found])
