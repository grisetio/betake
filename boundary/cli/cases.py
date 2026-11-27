from __future__ import annotations

import json
import re
import sys
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import UTC, date, datetime
from pathlib import Path, PurePosixPath
from typing import Final, cast

HERE: Final = Path(__file__).resolve().parent
REPOSITORY_ROOT: Final = HERE.parents[1]
CASES_DIRECTORY: Final = HERE / "cases"
SKILL_PATH: Final = HERE / "skill.md"
CASE_FILE: Final = "case.json"
STREAMS: Final = ("stdout", "stderr")
STREAM_MODES: Final = ("pipe", "devnull", "closed", "broken")
PLATFORMS: Final = ("darwin", "linux")
SOCKET_MODES: Final = ("listening", "absent", "refusing")
FILE_KINDS: Final = ("directory", "fifo")
TIMED_OUT: Final = "timed out"
SIGNALLED: Final = re.compile(r"signal [1-9][0-9]?")
DEFAULT_TIMEOUT_SECONDS: Final = 10.0
MAX_TIMEOUT_SECONDS: Final = 60.0
CASE_KEYS: Final = frozenset(
    {
        "args",
        "name",
        "env",
        "stdin",
        "streams",
        "files",
        "socket",
        "connections",
        "timeout",
        "exit",
        "from",
        "issue",
        "terminal",
        "signal",
    }
)
STEP_KEYS: Final = frozenset({"receive", "send", "chunks", "hang"})
TERMINAL_STREAMS: Final = {
    True: ("stdin", "stdout"),
    False: (),
    "stdin": ("stdin",),
    "stdout": ("stdout",),
}
FILE_KEYS: Final = frozenset({"text", "bytes", "size", "kind", "symlink"})
CASE_FILES: Final = frozenset(
    {
        CASE_FILE,
        *STREAMS,
        *(f"{stream}.{platform}" for stream in STREAMS for platform in PLATFORMS),
    }
)
LONE_SURROGATE: Final = re.compile("[\ud800-\udfff]")
ISO_DATE: Final = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}")
DATED_ZONE: Final = "UTC"


class CaseError(ValueError):
    pass


@dataclass(frozen=True)
class Step:
    receive: Mapping[str, object] | None
    send: tuple[bytes | Mapping[str, object], ...]
    chunks: tuple[int, ...]
    hang: bool


@dataclass(frozen=True)
class Fixture:
    text: str | None = None
    data: bytes | None = None
    size: int | None = None
    kind: str | None = None
    symlink: str | None = None


@dataclass(frozen=True)
class Case:
    name: str
    directory: Path
    args: tuple[str, ...]
    program: str | None
    env: Mapping[str, str | None]
    stdin: bytes
    streams: Mapping[str, str]
    files: Mapping[str, Fixture]
    socket: str
    connections: tuple[tuple[Step, ...], ...]
    timeout: float
    exit: int | str
    runs_from: date | None = None
    issue: int | None = None
    terminal: tuple[str, ...] = ()
    signal: int | None = None

    def stream_path(self, stream: str) -> Path:
        specific = self.directory / f"{stream}.{sys.platform}"
        return specific if specific.exists() else self.directory / stream

    def waits_until(self, today: date) -> date | None:
        if self.runs_from is None or today >= self.runs_from:
            return None
        return self.runs_from

    def expected(self, stream: str) -> bytes:
        path = self.stream_path(stream)
        return path.read_bytes() if path.exists() else b""


def today_in_dated_zone() -> date:
    return datetime.now(UTC).date()


def relative(path: Path) -> str:
    return str(path.relative_to(REPOSITORY_ROOT))


def case_names() -> list[str]:
    return sorted(
        path.name for path in CASES_DIRECTORY.iterdir() if (path / CASE_FILE).is_file()
    )


def canonical(data: object) -> str:
    text = json.dumps(data, indent=2, ensure_ascii=False)
    return LONE_SURROGATE.sub(lambda found: f"\\u{ord(found[0]):04x}", text) + "\n"


def frame_text(message: Mapping[str, object]) -> str:
    return json.dumps(message, separators=(",", ":"))


def raw_bytes(text: str) -> bytes:
    return text.encode("latin-1")


class _Reader:
    def __init__(self, where: Path) -> None:
        self.where = where

    def require(self, condition: bool, problem: str) -> None:
        if not condition:
            raise CaseError(f"{relative(self.where)}: {problem}")

    def mapping(self, value: object, label: str) -> dict[str, object]:
        self.require(
            isinstance(value, dict) and all(isinstance(key, str) for key in value),
            f"{label} must be an object",
        )
        return cast("dict[str, object]", value)

    def known(
        self, fields: Mapping[str, object], keys: frozenset[str], label: str
    ) -> None:
        unknown = sorted(set(fields) - keys)
        self.require(not unknown, f"{label} has unknown keys {unknown}")

    def text_list(self, value: object, label: str) -> list[str]:
        self.require(
            isinstance(value, list) and all(isinstance(item, str) for item in value),
            f"{label} must be a list of strings",
        )
        return cast("list[str]", value)

    def day(self, value: object, label: str) -> date | None:
        if value is None:
            return None
        problem = f"{label} must be a date such as 2026-11-26"
        self.require(
            isinstance(value, str) and ISO_DATE.fullmatch(value) is not None, problem
        )
        try:
            return date.fromisoformat(cast("str", value))
        except ValueError:
            self.require(False, problem)
            raise

    def raw(self, text: str, label: str) -> bytes:
        try:
            return raw_bytes(text)
        except UnicodeEncodeError:
            self.require(False, f"{label} holds a character above \\u00ff")
            raise

    def step(self, value: object, label: str) -> Step:
        fields = self.mapping(value, label)
        self.known(fields, STEP_KEYS, label)
        receive = fields.get("receive")
        if receive is not None:
            self.mapping(receive, f"{label}.receive")
        send = fields.get("send", [])
        self.require(isinstance(send, list), f"{label}.send must be a list")
        replies = tuple(
            self.raw(item, f"{label}.send[{number}]")
            if isinstance(item, str)
            else self.mapping(item, f"{label}.send[{number}]")
            for number, item in enumerate(cast("list[object]", send))
        )
        chunks = fields.get("chunks", [])
        self.require(
            isinstance(chunks, list)
            and all(type(size) is int and size > 0 for size in chunks),
            f"{label}.chunks must be a list of positive byte counts",
        )
        hang = fields.get("hang", False)
        self.require(type(hang) is bool, f"{label}.hang must be true or false")
        return Step(
            cast("Mapping[str, object] | None", receive),
            replies,
            tuple(cast("list[int]", chunks)),
            cast("bool", hang),
        )

    def fixture(self, path: str, value: object) -> Fixture:
        label = f"files[{path!r}]"
        pure = PurePosixPath(path)
        self.require(
            bool(path) and not pure.is_absolute() and ".." not in pure.parts,
            f"{label} must name a path inside the fixture directory",
        )
        if isinstance(value, str):
            return Fixture(text=value)
        fields = self.mapping(value, label)
        self.known(fields, FILE_KEYS, label)
        self.require(len(fields) == 1, f"{label} takes one of {sorted(FILE_KEYS)}")
        if "text" in fields:
            text = fields["text"]
            self.require(isinstance(text, str), f"{label}.text must be a string")
            return Fixture(text=cast("str", text))
        if "bytes" in fields:
            data = fields["bytes"]
            self.require(isinstance(data, str), f"{label}.bytes must be a string")
            return Fixture(data=self.raw(cast("str", data), f"{label}.bytes"))
        if "size" in fields:
            size = fields["size"]
            self.require(
                type(size) is int and size >= 0, f"{label}.size must be a byte count"
            )
            return Fixture(size=cast("int", size))
        if "kind" in fields:
            kind = fields["kind"]
            self.require(
                kind in FILE_KINDS, f"{label}.kind must be one of {FILE_KINDS}"
            )
            return Fixture(kind=cast("str", kind))
        target = fields["symlink"]
        self.require(isinstance(target, str), f"{label}.symlink must be a string")
        return Fixture(symlink=cast("str", target))


def load(name: str) -> Case:
    directory = CASES_DIRECTORY / name
    where = directory / CASE_FILE
    reader = _Reader(where)
    try:
        data = json.loads(where.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise CaseError(f"{relative(where)}: {error}") from error
    fields = reader.mapping(data, "a case")
    reader.known(fields, CASE_KEYS, "the case")
    stray = sorted(
        path.name for path in directory.iterdir() if path.name not in CASE_FILES
    )
    reader.require(not stray, f"its directory holds files no case reads: {stray}")
    args = reader.text_list(fields.get("args"), "args")
    program = fields.get("name")
    reader.require(
        program is None
        or (isinstance(program, str) and program != "" and "/" not in program),
        "name must be a file name",
    )
    env = reader.mapping(fields.get("env", {}), "env")
    reader.require(
        all(value is None or isinstance(value, str) for value in env.values()),
        "env must map names to strings or null",
    )
    stdin = fields.get("stdin", "")
    reader.require(isinstance(stdin, str), "stdin must be a string")
    streams = reader.mapping(fields.get("streams", {}), "streams")
    reader.require(
        set(streams) <= set(STREAMS)
        and all(mode in STREAM_MODES for mode in streams.values()),
        f"streams must map stdout or stderr to one of {STREAM_MODES}",
    )
    for stream, mode in streams.items():
        reader.require(
            mode == "pipe" or not any(directory.glob(f"{stream}*")),
            f"a {mode} {stream} captures nothing, so the case has no {stream} file",
        )
    files = reader.mapping(fields.get("files", {}), "files")
    socket = fields.get("socket", "listening")
    reader.require(socket in SOCKET_MODES, f"socket must be one of {SOCKET_MODES}")
    connections = fields.get("connections", [])
    reader.require(
        isinstance(connections, list)
        and all(isinstance(steps, list) for steps in connections),
        "connections must be a list of step lists",
    )
    reader.require(
        socket == "listening" or not connections,
        f"a {socket} socket takes no connections",
    )
    timeout = fields.get("timeout", DEFAULT_TIMEOUT_SECONDS)
    reader.require(
        type(timeout) in (int, float)
        and 0 < cast("float", timeout) <= MAX_TIMEOUT_SECONDS,
        f"timeout must be seconds above 0 and at most {MAX_TIMEOUT_SECONDS:g}",
    )
    named_terminal = fields.get("terminal", False)
    reader.require(
        type(named_terminal) in (bool, str) and named_terminal in TERMINAL_STREAMS,
        'terminal must be true, false, "stdin" or "stdout"',
    )
    terminal = TERMINAL_STREAMS.get(cast("bool | str", named_terminal), ())
    reader.require(
        "stdin" not in terminal or stdin == "",
        "a case with stdin on the terminal has no stdin",
    )
    reader.require(
        "stdout" not in terminal or streams.get("stdout", "pipe") == "pipe",
        "a case with stdout on the terminal has a piped stdout",
    )
    signal = fields.get("signal")
    reader.require(
        signal is None or (type(signal) is int and 0 < signal < 32),
        "signal must be a signal number",
    )
    reader.require(
        signal is None
        or any(
            isinstance(step, dict) and step.get("hang") is True
            for steps in cast("list[list[object]]", connections)
            for step in steps
        ),
        "a signal is sent when the broker reaches a step that sets hang, so the case needs one",
    )
    exit_code = fields.get("exit")
    reader.require(
        (type(exit_code) is int and 0 <= exit_code <= 255)
        or exit_code == TIMED_OUT
        or (isinstance(exit_code, str) and SIGNALLED.fullmatch(exit_code) is not None),
        f"exit must be 0 to 255, {TIMED_OUT!r} or 'signal N'",
    )
    runs_from = reader.day(fields.get("from"), "from")
    reader.require(
        runs_from is None or env.get("TZ") == DATED_ZONE,
        f"a case with from sets env TZ to {DATED_ZONE}, the zone the runner reads the day in",
    )
    issue = fields.get("issue")
    reader.require(
        issue is None or (type(issue) is int and issue > 0),
        "issue must be the number of the issue that reports the bug the case pins",
    )
    return Case(
        name=name,
        directory=directory,
        args=tuple(args),
        program=cast("str | None", program),
        env=cast("dict[str, str | None]", env),
        stdin=cast("str", stdin).encode("utf-8", "surrogateescape"),
        streams={
            stream: cast("str", streams.get(stream, "pipe")) for stream in STREAMS
        },
        files={path: reader.fixture(path, value) for path, value in files.items()},
        socket=cast("str", socket),
        connections=tuple(
            tuple(
                reader.step(step, f"connections[{index}][{number}]")
                for number, step in enumerate(steps)
            )
            for index, steps in enumerate(cast("list[list[object]]", connections))
        ),
        timeout=float(cast("float", timeout)),
        exit=cast("int | str", exit_code),
        runs_from=runs_from,
        issue=cast("int | None", issue),
        terminal=terminal,
        signal=cast("int | None", signal),
    )


def comparable(text: str) -> str:
    try:
        message = json.loads(text)
    except ValueError:
        return text
    if not isinstance(message, dict) or frame_text(message) != text:
        return f"not compact ASCII JSON: {text}"
    return text


def received_lines(connections: tuple[tuple[str, ...], ...]) -> list[str]:
    return [
        f"connection {index}: {comparable(message)}\n"
        for index, messages in enumerate(connections, start=1)
        for message in messages
    ]
