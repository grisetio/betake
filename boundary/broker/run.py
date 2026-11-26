from __future__ import annotations

import json
import os
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final, cast

from ..frames import FrameError, FrameReader, encode
from .adapter import ASKED, ENDED, SCRIPT
from .cases import (
    PLACES,
    Adapter,
    Case,
    Closed,
    Exit,
    Files,
    HangUp,
    Journal,
    Output,
    Placed,
    Receive,
    Send,
    Signal,
    frame_text,
    signal_number,
)
from .journal import JournalUnreadable, full_row, read_rows
from .placeholders import Bindings, match, shown_diff

BINARY_VARIABLE: Final = "BETAKE_BROKER_BIN"
ADAPTER_VARIABLE: Final = "BETAKE_ADAPTER_COMMAND"
ADAPTER_LAUNCHER: Final = Path(__file__).resolve().parent / "adapter.py"
SYNC: Final = "sync"
TIMES: Final = "times"
CLOCK_FLAG: Final = "--controllable-clock"
SEARCH_PATH: Final = "/usr/bin:/bin"
UMASK: Final = 0o022
ROOT: Final = "<root>"
READY_SECONDS: Final = 90.0
STOP_SECONDS: Final = 30.0
SETTLE_SECONDS: Final = 0.2
POLL_SECONDS: Final = 0.05
LOG_TAIL_BYTES: Final = 3000
PLACED_MARK: Final = " placed"
STUB_RELEASE: Final = "[App]\nVersion=1.0\nBuildID=1\n"
STUB_LAYOUTS: Final = (
    (Path("Contents/MacOS/firefox"), Path("Contents/Resources")),
    (Path("firefox"), Path()),
)


class BinaryMissing(RuntimeError):
    pass


def binary() -> Path:
    named = os.environ.get(BINARY_VARIABLE)
    if named:
        return Path(named).absolute()
    entry_point = Path(sys.executable).parent / "betake-broker"
    if not entry_point.is_file():
        raise BinaryMissing(
            f"{BINARY_VARIABLE} is unset and the project's betake-broker is not at "
            f"{entry_point}; set {BINARY_VARIABLE} or run through devenv shell -- uv run"
        )
    return entry_point


@dataclass(frozen=True)
class Places:
    root: Path

    @property
    def data(self) -> Path:
        return self.root / "data"

    @property
    def runtime(self) -> Path:
        return self.root / "runtime"

    @property
    def socket(self) -> Path:
        return self.root / "run" / "broker.sock"

    @property
    def home(self) -> Path:
        return self.root / "home"

    @property
    def browser(self) -> Path:
        return self.root / "browser"

    @property
    def adapter(self) -> Path:
        return self.root / "adapter"

    @property
    def log(self) -> Path:
        return self.root / "broker.log"

    @property
    def placed(self) -> Path:
        return self.root / "placed"


def environment(
    places: Places,
    *,
    adapter: bool = False,
    changes: Mapping[str, str | None] | None = None,
) -> dict[str, str]:
    built = {
        "PATH": SEARCH_PATH,
        "HOME": str(places.home),
        "BETAKE_DATA_DIR": str(places.data),
        "BETAKE_RUNTIME_DIR": str(places.runtime),
        "BETAKE_SOCKET_PATH": str(places.socket),
        "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(places.browser),
    }
    if adapter:
        built[ADAPTER_VARIABLE] = json.dumps(
            [sys.executable, str(ADAPTER_LAUNCHER), str(places.adapter)]
        )
    for name, value in (changes or {}).items():
        if value is None:
            built.pop(name, None)
        else:
            built[name] = cast("str", substituted(value, places.root))
    return built


def write_adapter_scripts(case: Case, places: Places) -> None:
    places.adapter.mkdir(mode=0o700)
    for number, script in enumerate(case.adapter, start=1):
        (places.adapter / SCRIPT.format(number)).write_text(
            json.dumps(substituted(script, places.root)), encoding="utf-8"
        )


def _launch_number(path: Path) -> int:
    return int(path.stem.rpartition("-")[2])


def running_launches(directory: Path) -> list[int]:
    return sorted(
        number
        for number in map(_launch_number, directory.glob(ASKED.format("*")))
        if not (directory / ENDED.format(number)).exists()
    )


def asked(directory: Path) -> list[list[dict[str, object]]]:
    launches: list[list[dict[str, object]]] = []
    for path in sorted(directory.glob(ASKED.format("*")), key=_launch_number):
        messages: list[dict[str, object]] = []
        numbers: dict[object, int] = {}
        for line in path.read_text(encoding="utf-8").splitlines():
            entry = cast("dict[str, object]", json.loads(line))
            message = cast("dict[str, object]", entry["received"])
            if message.get("type") == "request":
                if message.get("operation") == SYNC:
                    continue
                number = len(numbers) + 1
                numbers[message.get("request_id")] = number
                message["request_id"] = number
            elif message.get("type") == "cancel":
                message["request_id"] = numbers.get(message.get("request_id"), 0)
            if entry["attachments_hex"]:
                message["attachments_hex"] = entry["attachments_hex"]
            messages.append(message)
        launches.append(_runs(messages))
    return launches


def _unnumbered(message: Mapping[str, object]) -> dict[str, object]:
    return {
        key: value for key, value in message.items() if key not in ("request_id", TIMES)
    }


def _runs(messages: list[dict[str, object]]) -> list[dict[str, object]]:
    runs: list[dict[str, object]] = []
    for message in messages:
        last = runs[-1] if runs else None
        if (
            last is not None
            and message.get("type") == "request"
            and _unnumbered(last) == _unnumbered(message)
        ):
            last[TIMES] = cast("int", last.get(TIMES, 1)) + 1
        else:
            runs.append(message)
    return runs


def arguments(case: Case, executable: Path) -> list[str]:
    return [str(executable), *([CLOCK_FLAG] if case.clock else []), *case.arguments]


def substituted(value: object, root: Path) -> object:
    if isinstance(value, str):
        return value.replace(ROOT, str(root))
    if isinstance(value, dict):
        return {
            key: substituted(item, root)
            for key, item in cast("dict[str, object]", value).items()
        }
    if isinstance(value, list):
        return [substituted(item, root) for item in cast("list[object]", value)]
    return value


def recorded(value: object, root: Path) -> object:
    if isinstance(value, str):
        return value.replace(str(root), ROOT)
    if isinstance(value, dict):
        return {
            key: recorded(item, root)
            for key, item in cast("dict[str, object]", value).items()
        }
    if isinstance(value, list):
        return [recorded(item, root) for item in cast("list[object]", value)]
    return value


def make_stub_browser(directory: Path) -> None:
    for executable, resources in STUB_LAYOUTS:
        (directory / executable).parent.mkdir(parents=True, exist_ok=True)
        (directory / executable).write_bytes(b"")
        (directory / resources).mkdir(parents=True, exist_ok=True)
        (directory / resources / "application.ini").write_text(STUB_RELEASE)


def _parents(root: Path, path: Path) -> None:
    for parent in reversed(path.relative_to(root).parents[:-1]):
        target = root / parent
        if not target.exists():
            target.mkdir()
            target.chmod(0o700)


def place(root: Path, path: str, placed: Placed) -> socket.socket | None:
    target = root / path
    _parents(root, target)
    held: socket.socket | None = None
    if placed.kind == "directory":
        target.mkdir()
    elif placed.kind == "file":
        target.write_text(placed.text, encoding="utf-8")
    else:
        held = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        held.bind(str(target))
        if placed.kind == "dead-socket":
            held.close()
            held = None
        else:
            held.listen()
    target.chmod(placed.mode)
    return held


def _kind(mode: int) -> str:
    if stat.S_ISDIR(mode):
        return "directory"
    if stat.S_ISREG(mode):
        return "file"
    if stat.S_ISSOCK(mode):
        return "socket"
    if stat.S_ISLNK(mode):
        return "symlink"
    return "other"


type Identity = tuple[int, int]


def identity(path: Path) -> Identity:
    found = path.lstat()
    return found.st_dev, found.st_ino


def keep(places: Places, number: int, path: str, placed: Placed) -> Identity:
    target = places.root / path
    if placed.kind != "directory":
        places.placed.mkdir(mode=0o700, exist_ok=True)
        os.link(target, places.placed / str(number))
    return identity(target)


def tree(root: Path, placed: Mapping[str, Identity]) -> dict[str, str]:
    found: dict[str, str] = {}
    for top in PLACES:
        start = root / top
        if not start.exists():
            continue
        for path in [start, *sorted(start.rglob("*"))]:
            mode = path.lstat().st_mode
            name = path.relative_to(root).as_posix()
            mark = PLACED_MARK if placed.get(name) == identity(path) else ""
            found[name] = f"{_kind(mode)} {stat.S_IMODE(mode):04o}{mark}"
    return dict(sorted(found.items()))


@dataclass(frozen=True)
class Seen:
    kind: str
    text: str = ""


@dataclass
class Outcome:
    root: Path
    observations: list[object] = field(default_factory=list)
    exited: int | str | None = None
    stopped: int | str | None = None
    problem: str | None = None
    log: str = ""


def _status(code: int) -> int | str:
    return code if code >= 0 else f"signal {-code}"


class _Conversation:
    def __init__(
        self,
        case: Case,
        places: Places,
        process: subprocess.Popen[bytes],
        placed: Mapping[str, Identity],
    ):
        self._case = case
        self._places = places
        self._process = process
        self._placed = placed
        self._sockets: dict[str, socket.socket] = {}
        self._readers: dict[str, FrameReader] = {}
        self.exited = False

    def close(self) -> None:
        for connection in self._sockets.values():
            connection.close()
        self._sockets.clear()

    def _connection(self, name: str) -> socket.socket:
        if name not in self._readers:
            connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            connection.settimeout(self._case.timeout)
            self._sockets[name] = connection
            self._readers[name] = FrameReader(connection)
            connection.connect(str(self._places.socket))
        return self._sockets[name]

    def _read(self, name: str) -> Seen:
        if name not in self._readers:
            return Seen("error", f"connection {name} was never opened")
        try:
            payload = self._readers[name].read()
        except TimeoutError:
            return Seen("timed out")
        except FrameError as error:
            return Seen("error", f"invalid frame: {error}")
        except OSError as error:
            return Seen("error", f"connection failed: {error.strerror or error}")
        if payload is None:
            return Seen("closed")
        try:
            return Seen("frame", payload.decode("utf-8"))
        except UnicodeDecodeError:
            return Seen("error", f"frame is not UTF-8: {payload!r}")

    def step(self, step: object) -> object:
        match step:
            case Send(connection=name, frame=frame):
                message = cast(
                    "dict[str, object]", substituted(frame, self._places.root)
                )
                try:
                    self._connection(name).sendall(encode(message))
                except OSError as error:
                    return f"could not send on {name}: {error.strerror or error}"
                return None
            case Receive(connection=name) | Closed(connection=name):
                return self._read(name)
            case HangUp(connection=name):
                self._readers.pop(name, None)
                connection = self._sockets.pop(name, None)
                if connection is None:
                    return f"connection {name} is not open"
                connection.close()
                return None
            case Journal(query=query):
                try:
                    return read_rows(
                        self._places.root,
                        query,
                        settled=self._process.poll() is not None,
                    )
                except JournalUnreadable as error:
                    return str(error)
            case Files():
                return tree(self._places.root, self._placed)
            case Adapter():
                deadline = time.monotonic() + self._case.timeout
                while running := running_launches(self._places.adapter):
                    if time.monotonic() > deadline:
                        return f"adapter launches {running} outlived the broker"
                    time.sleep(POLL_SECONDS)
                return asked(self._places.adapter)
            case Signal(name=name):
                if self._process.poll() is not None:
                    return "the broker had already exited"
                self._process.send_signal(cast("int", signal_number(name)))
                return None
            case Exit():
                try:
                    status = _status(self._process.wait(self._case.timeout))
                except subprocess.TimeoutExpired:
                    return "timed out"
                self.exited = True
                return status
            case Output():
                text = self._places.log.read_bytes().decode("utf-8", "replace")
                return text.replace(str(self._places.root), ROOT)
            case _:
                raise AssertionError(step)


def _ended_probe(path: Path) -> socket.socket | None:
    probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    probe.settimeout(POLL_SECONDS)
    try:
        probe.connect(str(path))
        probe.shutdown(socket.SHUT_WR)
    except OSError:
        probe.close()
        return None
    return probe


def _readiness(
    path: Path, process: subprocess.Popen[bytes], deadline: float
) -> str | None:
    probe: socket.socket | None = None
    try:
        while process.poll() is None:
            if time.monotonic() > deadline:
                return (
                    "the broker did not close an ended connection within "
                    f"{READY_SECONDS:g} s"
                )
            if probe is None:
                probe = _ended_probe(path)
                if probe is None:
                    time.sleep(POLL_SECONDS)
                continue
            try:
                received = probe.recv(1)
            except TimeoutError:
                continue
            except OSError:
                probe.close()
                probe = None
                continue
            if received:
                return (
                    "the broker answered a connection that sent no hello "
                    "instead of closing it"
                )
            return None
        return None
    finally:
        if probe is not None:
            probe.close()


def _ended(process: subprocess.Popen[bytes]) -> int | str | None:
    try:
        return _status(process.wait(SETTLE_SECONDS))
    except subprocess.TimeoutExpired:
        return None


def _stop(process: subprocess.Popen[bytes]) -> int | str:
    code = process.poll()
    if code is not None:
        return _status(code)
    process.send_signal(signal.SIGTERM)
    try:
        return _status(process.wait(STOP_SECONDS))
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
        return f"still running {STOP_SECONDS:g} s after SIGTERM, so killed"


def _tail(path: Path) -> str:
    try:
        data = path.read_bytes()
    except OSError:
        return ""
    return data[-LOG_TAIL_BYTES:].decode("utf-8", "replace")


def run(case: Case, executable: Path) -> Outcome:
    root = Path(tempfile.mkdtemp(prefix="bbr-")).resolve()
    places = Places(root)
    outcome = Outcome(root)
    held: list[socket.socket] = []
    placed: dict[str, Identity] = {}
    process: subprocess.Popen[bytes] | None = None
    conversation: _Conversation | None = None
    try:
        places.home.mkdir(mode=0o700)
        make_stub_browser(places.browser)
        if case.adapter:
            write_adapter_scripts(case, places)
        for number, (path, entry) in enumerate(case.place.items()):
            listener = place(root, path, entry)
            if listener is not None:
                held.append(listener)
            placed[path] = keep(places, number, path, entry)
        with places.log.open("wb") as log:
            process = subprocess.Popen(
                arguments(case, executable),
                env=environment(
                    places, adapter=bool(case.adapter), changes=case.environment
                ),
                cwd=root,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                umask=UMASK,
            )
        outcome.problem = _readiness(
            places.socket, process, time.monotonic() + READY_SECONDS
        )
        if outcome.problem is not None:
            return outcome
        conversation = _Conversation(case, places, process, placed)
        outcome.observations = [conversation.step(step) for step in case.steps]
        conversation.close()
        ended = _ended(process)
        if ended is None:
            outcome.stopped = _stop(process)
        elif not conversation.exited:
            outcome.exited = ended
        return outcome
    finally:
        if conversation is not None:
            conversation.close()
        if process is not None:
            _stop(process)
        for listener in held:
            listener.close()
        outcome.log = _tail(places.log)
        shutil.rmtree(root, ignore_errors=True)


def _where(number: int, step: object) -> str:
    return f"steps[{number}] {type(step).__name__.lower()}"


def _frame_problems(
    where: str,
    expected: Mapping[str, object],
    seen: Seen,
    root: Path,
    bindings: Bindings,
) -> list[str]:
    if seen.kind != "frame":
        detail = f": {seen.text}" if seen.text else ""
        return [f"{where}: expected a frame, got {seen.kind}{detail}"]
    template = frame_text(cast("dict[str, object]", substituted(expected, root)))
    problems = match(template, seen.text, bindings)
    if problems == ["differs"]:
        return [shown_diff(where, expected, _parsed(seen.text))]
    return [f"{where}: {problem}" for problem in problems]


def _parsed(text: str) -> object:
    try:
        return json.loads(text)
    except ValueError:
        return text


def _rows_problems(
    where: str,
    step: Journal,
    rows: object,
    root: Path,
    bindings: Bindings,
) -> list[str]:
    if not isinstance(rows, list):
        return [f"{where}: {rows}"]
    expected = [
        full_row(step.query, cast("dict[str, object]", substituted(row, root)))
        for row in step.rows or ()
    ]
    actual = cast("list[dict[str, object]]", rows)
    if len(expected) != len(actual):
        return [shown_diff(f"{where} rows", expected, actual)]
    problems: list[str] = []
    for number, (wanted, got) in enumerate(zip(expected, actual, strict=True)):
        found = match(frame_text(wanted), frame_text(got), bindings)
        if found == ["differs"]:
            problems.append(shown_diff(f"{where} row {number + 1}", wanted, got))
        else:
            problems.extend(f"{where} row {number + 1}: {problem}" for problem in found)
    return problems


def _asked_problems(
    where: str,
    launches: tuple[tuple[Mapping[str, object], ...], ...],
    seen: object,
    root: Path,
    bindings: Bindings,
) -> list[str]:
    if not isinstance(seen, list):
        return [f"{where}: {seen}"]
    expected = substituted([list(launch) for launch in launches], root)
    wanted = frame_text(cast("dict[str, object]", expected))
    found = match(wanted, frame_text(cast("dict[str, object]", seen)), bindings)
    if found == ["differs"]:
        return [shown_diff(where, recorded(expected, root), recorded(seen, root))]
    return [f"{where}: {problem}" for problem in found]


def differences(case: Case, outcome: Outcome) -> list[str]:
    if outcome.problem is not None:
        return [outcome.problem]
    found: list[str] = []
    bindings = Bindings()
    open_connections: set[str] = set()
    for number, (step, seen) in enumerate(
        zip(case.steps, outcome.observations, strict=True)
    ):
        where = _where(number, step)
        match step:
            case Send(connection=name):
                open_connections.add(name)
                if seen is not None:
                    found.append(f"{where}: {seen}")
            case Receive(frame=None):
                found.append(f"{where} is not recorded yet")
            case Receive(frame=frame):
                found.extend(
                    _frame_problems(
                        where,
                        cast("Mapping[str, object]", frame),
                        cast("Seen", seen),
                        outcome.root,
                        bindings,
                    )
                )
            case Closed(connection=name):
                open_connections.discard(name)
                observed = cast("Seen", seen)
                if observed.kind != "closed":
                    found.append(
                        f"{where}: expected the broker to close {name}, got "
                        f"{observed.kind} {observed.text}".rstrip()
                    )
            case HangUp(connection=name):
                open_connections.discard(name)
                if seen is not None:
                    found.append(f"{where}: {seen}")
            case Journal(rows=None):
                found.append(f"{where} is not recorded yet")
            case Journal():
                found.extend(_rows_problems(where, step, seen, outcome.root, bindings))
            case Files(tree=None):
                found.append(f"{where} is not recorded yet")
            case Files(tree=expected):
                if expected != seen:
                    found.append(shown_diff(where, expected, seen))
            case Adapter(launches=None):
                found.append(f"{where} is not recorded yet")
            case Adapter(launches=launches):
                found.extend(
                    _asked_problems(where, launches or (), seen, outcome.root, bindings)
                )
            case Signal():
                if seen is not None:
                    found.append(f"{where}: {seen}")
            case Exit(status=None):
                found.append(f"{where} is not recorded yet")
            case Exit(status=status):
                if status != seen:
                    found.append(f"{where}: expected {status}, got {seen}")
            case Output(text=None):
                found.append(f"{where} is not recorded yet")
            case Output(text=text):
                if text != seen:
                    found.append(shown_diff(where, text, seen))
            case _:
                raise AssertionError(step)
    found.extend(
        f"connection {name} was left open; end it with a closed or hang_up step"
        for name in sorted(open_connections)
    )
    found.extend(bindings.repeated_uuids())
    if outcome.exited is not None:
        found.append(
            f"the broker exited with {outcome.exited} before the runner stopped it, "
            "and no exit step expects it"
        )
    if outcome.stopped not in (None, 0):
        found.append(
            f"the broker ended with {outcome.stopped} when the runner stopped it "
            "after the last step"
        )
    return found


def failure(case: Case, outcome: Outcome, executable: Path) -> str | None:
    found = differences(case, outcome)
    if not found:
        return None
    lines = [f"case {case.name} fails on {executable}:", *found]
    if outcome.log:
        lines.extend(["the broker's output ended with:", outcome.log.rstrip()])
    return "\n".join(lines)
