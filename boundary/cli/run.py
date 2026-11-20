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

from .broker import REQUEST_ID, FakeBroker, Received, refuse_at
from .cases import SKILL_PATH, Case, expected_received, received_text

BINARY_VARIABLE: Final = "BETAKE_BIN"
SOCKET_VARIABLE: Final = "BETAKE_SOCKET_PATH"
SOCKET: Final = "<socket>"
SKILL_HASH: Final = "<skill-hash>"
SKILL_HASH_HEX: Final = 16
RUN_TIMEOUT_SECONDS: Final = 10.0
SHOWN_DIFF_LINES: Final = 12
GENERATED_REQUEST_ID: Final = re.compile(
    r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
)


class BinaryMissing(RuntimeError):
    pass


def binary() -> Path:
    named = os.environ.get(BINARY_VARIABLE)
    if named:
        return Path(named)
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
    exit: int
    stdout: bytes
    stderr: bytes
    connections: tuple[tuple[Received, ...], ...]


def _environment(case: Case, home: Path, socket_path: Path) -> dict[str, str]:
    environment = {
        "PATH": os.environ.get("PATH", os.defpath),
        "HOME": str(home),
        SOCKET_VARIABLE: SOCKET,
    }
    for name, value in case.env.items():
        if value is None:
            environment.pop(name, None)
        else:
            environment[name] = value
    return {
        name: value.replace(SOCKET, str(socket_path))
        for name, value in environment.items()
    }


def _normalized(value: object, replacements: Mapping[str, str]) -> object:
    if isinstance(value, str):
        return replacements.get(value, value)
    if isinstance(value, dict):
        return {key: _normalized(item, replacements) for key, item in value.items()}
    if isinstance(value, list):
        return [_normalized(item, replacements) for item in value]
    return value


def _normalized_message(message: Received, replacements: Mapping[str, str]) -> Received:
    if isinstance(message, str):
        return message
    return {key: _normalized(item, replacements) for key, item in message.items()}


def _request_ids(connections: Sequence[Sequence[Received]]) -> list[str]:
    return [
        named
        for messages in connections
        for message in messages
        if isinstance(message, dict)
        and isinstance(named := message.get("request_id"), str)
        and GENERATED_REQUEST_ID.fullmatch(named)
    ]


def _stream(data: bytes, replacements: Mapping[str, str]) -> bytes:
    for actual, placeholder in replacements.items():
        data = data.replace(actual.encode(), placeholder.encode())
    return data


def run(case: Case, executable: Path) -> Outcome:
    with tempfile.TemporaryDirectory(prefix="betake-boundary-") as scratch:
        root = Path(scratch)
        socket_path = root / "broker.sock"
        home = root / "home"
        home.mkdir()
        environment = _environment(case, home, socket_path)
        command = [str(executable), *case.args]
        stdin = case.stdin.encode()
        if case.socket == "listening":
            with FakeBroker(socket_path, case.connections) as broker:
                completed = _run_binary(command, environment, stdin)
            connections = [list(messages) for messages in broker.connections]
        else:
            if case.socket == "refusing":
                refuse_at(socket_path)
            completed = _run_binary(command, environment, stdin)
            connections = []
    request_ids = dict.fromkeys(_request_ids(connections), REQUEST_ID)
    in_messages = {**request_ids, skill_hash(): SKILL_HASH}
    in_streams = {**request_ids, str(socket_path): SOCKET}
    return Outcome(
        completed.returncode,
        _stream(completed.stdout, in_streams),
        _stream(completed.stderr, in_streams),
        tuple(
            tuple(_normalized_message(message, in_messages) for message in messages)
            for messages in connections
        ),
    )


def _run_binary(
    command: list[str], environment: dict[str, str], stdin: bytes
) -> subprocess.CompletedProcess[bytes]:
    try:
        return subprocess.run(
            command,
            input=stdin,
            capture_output=True,
            env=environment,
            check=False,
            timeout=RUN_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired as error:
        return subprocess.CompletedProcess(
            command,
            -1,
            error.stdout or b"",
            (error.stderr or b"")
            + f"\n[killed after {RUN_TIMEOUT_SECONDS:g} s]\n".encode(),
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
    for stream in ("stdout", "stderr"):
        expected = case.expected(stream)
        actual = outcome.stdout if stream == "stdout" else outcome.stderr
        if actual != expected:
            found.append(_diff(stream, _shown_lines(expected), _shown_lines(actual)))
    expected_messages = expected_received(case)
    actual_messages = received_text(outcome.connections)
    if actual_messages != expected_messages:
        found.append(
            _diff("messages sent to the broker", expected_messages, actual_messages)
        )
    return found


def failure(case: Case, outcome: Outcome, executable: Path) -> str | None:
    found = differences(case, outcome)
    if not found:
        return None
    return "\n".join([f"case {case.name} fails on {executable}:", *found])
