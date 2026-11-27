from __future__ import annotations

import json
import re
import signal
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
from typing import Final, cast

from .journal import QUERIES

HERE: Final = Path(__file__).resolve().parent
REPOSITORY_ROOT: Final = HERE.parents[1]
CASES_DIRECTORY: Final = HERE / "cases"
CASE_FILE: Final = "case.json"
CASE_KEYS: Final = frozenset({"launch", "place", "steps", "timeout"})
LAUNCH_KEYS: Final = frozenset({"clock", "adapter", "arguments", "environment"})
PLACE_KEYS: Final = frozenset({"text", "kind", "mode"})
PLACE_KINDS: Final = ("file", "directory", "dead-socket", "live-socket")
PLACES: Final = ("data", "runtime", "run", "home")
CONNECTION: Final = re.compile(r"[a-z][a-z0-9-]*")
MODE: Final = re.compile(r"0[0-7]{3}")
SIGNALLED: Final = re.compile(r"signal [1-9][0-9]?")
VARIABLE: Final = re.compile(r"BETAKE_[A-Z0-9_]+")
DEFAULT_TIMEOUT_SECONDS: Final = 15.0
MAX_TIMEOUT_SECONDS: Final = 120.0


class CaseError(ValueError):
    pass


@dataclass(frozen=True)
class Send:
    connection: str
    frame: Mapping[str, object]


@dataclass(frozen=True)
class Receive:
    connection: str
    frame: Mapping[str, object] | None


@dataclass(frozen=True)
class Closed:
    connection: str


@dataclass(frozen=True)
class HangUp:
    connection: str


@dataclass(frozen=True)
class Journal:
    query: str
    rows: tuple[Mapping[str, object], ...] | None


@dataclass(frozen=True)
class Files:
    tree: Mapping[str, str] | None


@dataclass(frozen=True)
class Adapter:
    launches: tuple[tuple[Mapping[str, object], ...], ...] | None


@dataclass(frozen=True)
class Signal:
    name: str


@dataclass(frozen=True)
class Exit:
    status: int | str | None


@dataclass(frozen=True)
class Output:
    text: str | None


type Step = (
    Send
    | Receive
    | Closed
    | HangUp
    | Journal
    | Files
    | Adapter
    | Signal
    | Exit
    | Output
)

STEP_FIELDS: Final[Mapping[str, frozenset[str]]] = {
    "send": frozenset({"frame"}),
    "receive": frozenset({"frame"}),
    "closed": frozenset(),
    "hang_up": frozenset(),
    "journal": frozenset({"rows"}),
    "files": frozenset(),
    "adapter": frozenset(),
    "signal": frozenset(),
    "exit": frozenset(),
    "output": frozenset(),
}


@dataclass(frozen=True)
class Placed:
    kind: str
    text: str
    mode: int


@dataclass(frozen=True)
class Case:
    name: str
    directory: Path
    clock: bool
    adapter: tuple[Mapping[str, object], ...]
    place: Mapping[str, Placed]
    steps: tuple[Step, ...]
    timeout: float
    arguments: tuple[str, ...] = ()
    environment: Mapping[str, str | None] = field(default_factory=dict)


def relative(path: Path) -> str:
    return str(path.relative_to(REPOSITORY_ROOT))


def case_names() -> list[str]:
    return sorted(
        path.name for path in CASES_DIRECTORY.iterdir() if (path / CASE_FILE).is_file()
    )


def canonical(data: object) -> str:
    return json.dumps(data, indent=2, ensure_ascii=False) + "\n"


def frame_text(message: Mapping[str, object]) -> str:
    return json.dumps(message, allow_nan=False, separators=(",", ":"))


def signal_number(name: str) -> int | None:
    try:
        return int(signal.Signals[f"SIG{name}"])
    except KeyError:
        return None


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

    def inside(self, path: str, label: str) -> None:
        pure = PurePosixPath(path)
        self.require(
            not pure.is_absolute()
            and ".." not in pure.parts
            and len(pure.parts) > 1
            and pure.parts[0] in PLACES,
            f"{label} must name a path inside one of {list(PLACES)}",
        )

    def placed(self, path: str, value: object) -> Placed:
        label = f"place[{path!r}]"
        self.inside(path, label)
        if isinstance(value, str):
            return Placed("file", value, 0o600)
        fields = self.mapping(value, label)
        self.known(fields, PLACE_KEYS, label)
        kind = fields.get("kind", "file")
        self.require(kind in PLACE_KINDS, f"{label}.kind must be one of {PLACE_KINDS}")
        text = fields.get("text", "")
        self.require(
            isinstance(text, str) and (kind == "file" or not text),
            f"{label}.text must be a string, and only a file has text",
        )
        mode = fields.get("mode", "0700" if kind == "directory" else "0600")
        self.require(
            isinstance(mode, str) and MODE.fullmatch(mode) is not None,
            f"{label}.mode must be four octal digits such as '0600'",
        )
        return Placed(cast("str", kind), cast("str", text), int(cast("str", mode), 8))

    def connection(self, value: object, label: str) -> str:
        self.require(
            isinstance(value, str) and CONNECTION.fullmatch(value) is not None,
            f"{label} must name a connection such as 'a'",
        )
        return cast("str", value)

    def step(self, value: object, label: str) -> Step:
        fields = self.mapping(value, label)
        actions = [key for key in fields if key in STEP_FIELDS]
        self.require(
            len(actions) == 1, f"{label} takes exactly one of {sorted(STEP_FIELDS)}"
        )
        action = actions[0]
        self.known(fields, STEP_FIELDS[action] | {action}, label)
        subject = fields[action]
        match action:
            case "send":
                return Send(
                    self.connection(subject, f"{label}.send"),
                    self.mapping(fields.get("frame"), f"{label}.frame"),
                )
            case "receive":
                frame = fields.get("frame")
                return Receive(
                    self.connection(subject, f"{label}.receive"),
                    None if frame is None else self.mapping(frame, f"{label}.frame"),
                )
            case "closed":
                return Closed(self.connection(subject, f"{label}.closed"))
            case "hang_up":
                return HangUp(self.connection(subject, f"{label}.hang_up"))
            case "journal":
                self.require(
                    subject in QUERIES,
                    f"{label}.journal must be one of {list(QUERIES)}",
                )
                rows = fields.get("rows")
                self.require(
                    rows is None or isinstance(rows, list),
                    f"{label}.rows must be a list of row objects",
                )
                return Journal(
                    cast("str", subject),
                    None
                    if rows is None
                    else tuple(
                        self.mapping(row, f"{label}.rows[{number}]")
                        for number, row in enumerate(cast("list[object]", rows))
                    ),
                )
            case "files":
                if subject is None:
                    return Files(None)
                tree = self.mapping(subject, f"{label}.files")
                self.require(
                    all(isinstance(entry, str) for entry in tree.values()),
                    f"{label}.files must map paths to 'kind mode' strings",
                )
                return Files(cast("dict[str, str]", tree))
            case "adapter":
                if subject is None:
                    return Adapter(None)
                self.require(
                    isinstance(subject, list)
                    and all(isinstance(launch, list) for launch in subject),
                    f"{label}.adapter must be null or one list of messages per launch",
                )
                return Adapter(
                    tuple(
                        tuple(
                            self.mapping(
                                message, f"{label}.adapter[{launch}][{number}]"
                            )
                            for number, message in enumerate(messages)
                        )
                        for launch, messages in enumerate(
                            cast("list[list[object]]", subject)
                        )
                    )
                )
            case "signal":
                self.require(
                    isinstance(subject, str) and signal_number(subject) is not None,
                    f"{label}.signal must name a signal such as 'TERM'",
                )
                return Signal(cast("str", subject))
            case "output":
                self.require(
                    subject is None or isinstance(subject, str),
                    f"{label}.output must be null or the text the broker printed",
                )
                return Output(cast("str | None", subject))
            case _:
                self.require(
                    subject is None
                    or (type(subject) is int and 0 <= subject <= 255)
                    or (
                        isinstance(subject, str)
                        and SIGNALLED.fullmatch(subject) is not None
                    ),
                    f"{label}.exit must be null, 0 to 255 or 'signal N'",
                )
                return Exit(cast("int | str | None", subject))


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
    stray = sorted(path.name for path in directory.iterdir() if path.name != CASE_FILE)
    reader.require(not stray, f"its directory holds files no case reads: {stray}")
    launch = reader.mapping(fields.get("launch", {}), "launch")
    reader.known(launch, LAUNCH_KEYS, "launch")
    clock = launch.get("clock", False)
    reader.require(type(clock) is bool, "launch.clock must be true or false")
    scripts = launch.get("adapter", [])
    reader.require(
        isinstance(scripts, list), "launch.adapter must be a list of adapter scripts"
    )
    adapter = tuple(
        reader.mapping(script, f"launch.adapter[{number}]")
        for number, script in enumerate(cast("list[object]", scripts))
    )
    arguments = launch.get("arguments", [])
    reader.require(
        isinstance(arguments, list)
        and all(isinstance(argument, str) for argument in arguments),
        "launch.arguments must be a list of strings",
    )
    environment = reader.mapping(launch.get("environment", {}), "launch.environment")
    reader.require(
        all(VARIABLE.fullmatch(name) is not None for name in environment)
        and all(
            value is None or isinstance(value, str) for value in environment.values()
        ),
        "launch.environment must map BETAKE_ variables to a string, or null to unset one",
    )
    place = reader.mapping(fields.get("place", {}), "place")
    steps = fields.get("steps")
    reader.require(
        isinstance(steps, list) and bool(steps), "steps must be a non-empty list"
    )
    timeout = fields.get("timeout", DEFAULT_TIMEOUT_SECONDS)
    reader.require(
        type(timeout) in (int, float)
        and 0 < cast("float", timeout) <= MAX_TIMEOUT_SECONDS,
        f"timeout must be seconds above 0 and at most {MAX_TIMEOUT_SECONDS:g}",
    )
    read = tuple(
        reader.step(step, f"steps[{number}]")
        for number, step in enumerate(cast("list[object]", steps))
    )
    exited = False
    for number, step in enumerate(read):
        exited = exited or isinstance(step, Exit)
        if isinstance(step, Adapter):
            reader.require(
                bool(adapter) and exited,
                f"steps[{number}].adapter needs launch.adapter and an earlier exit "
                "step, since the adapter has read everything only once the broker "
                "has stopped",
            )
    return Case(
        name=name,
        directory=directory,
        clock=cast("bool", clock),
        adapter=adapter,
        place={path: reader.placed(path, value) for path, value in place.items()},
        steps=read,
        timeout=float(cast("float", timeout)),
        arguments=tuple(cast("list[str]", arguments)),
        environment=cast("dict[str, str | None]", environment),
    )
