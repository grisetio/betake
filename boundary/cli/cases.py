from __future__ import annotations

import json
import sys
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final, cast

HERE: Final = Path(__file__).resolve().parent
REPOSITORY_ROOT: Final = HERE.parents[1]
CASES_DIRECTORY: Final = HERE / "cases"
SKILL_PATH: Final = HERE / "skill.md"
CASE_FILE: Final = "case.json"
STREAMS: Final = ("stdout", "stderr")
PLATFORMS: Final = ("darwin", "linux")
SOCKET_MODES: Final = ("listening", "absent", "refusing")
CASE_KEYS: Final = frozenset({"args", "env", "stdin", "socket", "connections", "exit"})
STEP_KEYS: Final = frozenset({"receive", "send"})
CASE_FILES: Final = frozenset(
    {
        CASE_FILE,
        *STREAMS,
        *(f"{stream}.{platform}" for stream in STREAMS for platform in PLATFORMS),
    }
)


class CaseError(ValueError):
    pass


@dataclass(frozen=True)
class Step:
    receive: Mapping[str, object] | None
    send: tuple[Mapping[str, object], ...]


@dataclass(frozen=True)
class Case:
    name: str
    directory: Path
    args: tuple[str, ...]
    env: Mapping[str, str | None]
    stdin: str
    socket: str
    connections: tuple[tuple[Step, ...], ...]
    exit: int

    def stream_path(self, stream: str) -> Path:
        specific = self.directory / f"{stream}.{sys.platform}"
        return specific if specific.exists() else self.directory / stream

    def expected(self, stream: str) -> bytes:
        path = self.stream_path(stream)
        return path.read_bytes() if path.exists() else b""


def relative(path: Path) -> str:
    return str(path.relative_to(REPOSITORY_ROOT))


def case_names() -> list[str]:
    return sorted(
        path.name for path in CASES_DIRECTORY.iterdir() if (path / CASE_FILE).is_file()
    )


def canonical(data: object) -> str:
    return json.dumps(data, indent=2, ensure_ascii=False) + "\n"


def _require(condition: bool, where: Path, problem: str) -> None:
    if not condition:
        raise CaseError(f"{relative(where)}: {problem}")


def _is_object(value: object) -> bool:
    return isinstance(value, dict) and all(isinstance(key, str) for key in value)


def _step(value: object, where: Path, label: str) -> Step:
    _require(_is_object(value), where, f"{label} must be an object")
    fields = cast("dict[str, object]", value)
    unknown = sorted(set(fields) - STEP_KEYS)
    _require(not unknown, where, f"{label} has unknown keys {unknown}")
    receive = fields.get("receive")
    _require(
        receive is None or _is_object(receive),
        where,
        f"{label}.receive must be an object",
    )
    send = fields.get("send", [])
    _require(
        isinstance(send, list) and all(_is_object(message) for message in send),
        where,
        f"{label}.send must be a list of objects",
    )
    return Step(
        cast("Mapping[str, object] | None", receive),
        tuple(cast("list[Mapping[str, object]]", send)),
    )


def load(name: str) -> Case:
    directory = CASES_DIRECTORY / name
    where = directory / CASE_FILE
    try:
        data = json.loads(where.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise CaseError(f"{relative(where)}: {error}") from error
    _require(_is_object(data), where, "a case must be a JSON object")
    fields = cast("dict[str, object]", data)
    unknown = sorted(set(fields) - CASE_KEYS)
    _require(not unknown, where, f"unknown keys {unknown}")
    stray = sorted(
        path.name for path in directory.iterdir() if path.name not in CASE_FILES
    )
    _require(not stray, directory, f"holds files no case reads: {stray}")
    args = fields.get("args")
    _require(
        isinstance(args, list) and all(isinstance(arg, str) for arg in args),
        where,
        "args must be a list of strings",
    )
    env = fields.get("env", {})
    _require(
        _is_object(env)
        and all(
            value is None or isinstance(value, str)
            for value in cast("dict[str, object]", env).values()
        ),
        where,
        "env must map names to strings or null",
    )
    stdin = fields.get("stdin", "")
    _require(isinstance(stdin, str), where, "stdin must be a string")
    socket = fields.get("socket", "listening")
    _require(socket in SOCKET_MODES, where, f"socket must be one of {SOCKET_MODES}")
    connections = fields.get("connections", [])
    _require(
        isinstance(connections, list)
        and all(isinstance(steps, list) for steps in connections),
        where,
        "connections must be a list of step lists",
    )
    _require(
        socket == "listening" or not connections,
        where,
        f"a {socket} socket takes no connections",
    )
    exit_code = fields.get("exit")
    _require(
        type(exit_code) is int and 0 <= exit_code <= 255,
        where,
        "exit must be an integer from 0 to 255",
    )
    return Case(
        name=name,
        directory=directory,
        args=tuple(cast("list[str]", args)),
        env=cast("dict[str, str | None]", env),
        stdin=cast("str", stdin),
        socket=cast("str", socket),
        connections=tuple(
            tuple(
                _step(step, where, f"connections[{index}][{number}]")
                for number, step in enumerate(steps)
            )
            for index, steps in enumerate(cast("list[list[object]]", connections))
        ),
        exit=cast("int", exit_code),
    )


def received_text(connections: Sequence[Sequence[object]]) -> list[str]:
    return [
        f"connection {index}: "
        + (
            json.dumps(message, sort_keys=True, ensure_ascii=False)
            if isinstance(message, dict)
            else str(message)
        )
        + "\n"
        for index, messages in enumerate(connections, start=1)
        for message in messages
    ]


def expected_received(case: Case) -> list[str]:
    return received_text(
        [
            [
                "nothing recorded yet" if step.receive is None else dict(step.receive)
                for step in steps
            ]
            for steps in case.connections
        ]
    )
