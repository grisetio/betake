from __future__ import annotations

import argparse
import hashlib
import json
import math
import struct
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from itertools import zip_longest
from pathlib import Path
from typing import IO, Any, Final

PROTOCOL: Final = "betake-adapter"
OFFER: Final[Mapping[str, Any]] = {"name": PROTOCOL, "major": 1, "minors": [0]}
LENGTH: Final = struct.Struct(">I")
MAX_FRAME_BYTES: Final = 64 * 1024 * 1024
RESULT_REFERENCE: Final = "$result"
STEP_MEMBERS: Final[Mapping[str, frozenset[str]]] = {
    "hello": frozenset(),
    "request": frozenset({"arguments", "deadline_ms", "attachments_hex", "wait"}),
    "cancel": frozenset(),
    "await": frozenset(),
    "send": frozenset({"attachments_hex"}),
    "close": frozenset(),
}
SHOWN_CHARACTERS: Final = 1000
ABSENT: Final = object()

STEPS_HELP: Final = """\
each line of the steps file is one JSON object:
  {"request": "get_title", "arguments": {"tab_id": "t1"}}
        send a request and wait for its result; request ids count from 1
        "wait": false                  go on without its result
        "deadline_ms": 500             instead of --deadline-ms
        "attachments_hex": ["6869"]    raw frames, named by index in arguments
        {"$result": 1, "path": ["tab_id"]} in arguments stands for that part
        of the result of request 1
  {"cancel": 3}                        cancel request 3
  {"await": {"result": 3}}             wait for the result of request 3
  {"await": {"event": "stream_frame", "data": {"stream": 3}}}
        wait for the earliest such event no earlier await took
  {"send": {"type": "sync"}}           send any message as written
  {"hello": {"name": "betake-adapter", "major": 2, "minors": [0]}}
        first line only: the protocol offer, instead of major 1, minor 0
  {"close": true}                      close the adapter's input; only awaits
        may follow. The end of the file closes it too.

every message the adapter writes is printed as one JSON line, in arrival
order. A result line also names its operation, attachments become
{"bytes", "sha256"}, and the last line is the adapter's exit code.
"""


class ScriptError(Exception):
    pass


class Stuck(Exception):
    pass


class Malformed(Exception):
    pass


@dataclass(frozen=True)
class Step:
    place: str
    verb: str
    value: Any
    options: Mapping[str, Any]


def _refuse_constant(token: str) -> float:
    raise ValueError(token)


def _finite(text: str) -> float:
    value = float(text)
    if not math.isfinite(value):
        raise ValueError(text)
    return value


def parse_json(text: str) -> Any:
    return json.loads(text, parse_constant=_refuse_constant, parse_float=_finite)


def compact(value: object) -> str:
    return json.dumps(value, separators=(",", ":"), allow_nan=False)


def frame(payload: bytes) -> bytes:
    return LENGTH.pack(len(payload)) + payload


def read_frame(stream: IO[bytes], *, may_end: bool) -> bytes | None:
    prefix = stream.read(LENGTH.size)
    if not prefix and may_end:
        return None
    if len(prefix) < LENGTH.size:
        raise Malformed("the output ended inside a message")
    (length,) = LENGTH.unpack(prefix)
    if length > MAX_FRAME_BYTES:
        raise Malformed(
            f"a frame declares {length} bytes, over the {MAX_FRAME_BYTES}-byte limit"
        )
    payload = stream.read(length)
    if len(payload) < length:
        raise Malformed("the output ended inside a message")
    return payload


def read_message(stream: IO[bytes]) -> tuple[dict[str, Any], list[bytes]] | None:
    payload = read_frame(stream, may_end=True)
    if payload is None:
        return None
    try:
        message = parse_json(payload.decode("utf-8"))
    except (ValueError, RecursionError):
        raise Malformed("a frame is not JSON with finite numbers") from None
    if not isinstance(message, dict):
        raise Malformed("a frame is not a JSON object")
    count = message.get("attachments", 0)
    if "attachments" in message and (type(count) is not int or count < 1):
        raise Malformed("attachments is not a positive integer")
    attachments: list[bytes] = []
    for _ in range(count):
        blob = read_frame(stream, may_end=False)
        assert blob is not None
        attachments.append(blob)
    return message, attachments


def matches(expected: Mapping[str, Any], given: object) -> bool:
    return all(
        isinstance(given, dict) and key in given and given[key] == value
        for key, value in expected.items()
    )


def _need(condition: bool, place: str, problem: str) -> None:
    if not condition:
        raise ScriptError(f"{place}: {problem}")


def _is_int(value: object) -> bool:
    return type(value) is int


def _is_hex_list(value: object) -> bool:
    if not isinstance(value, list):
        return False
    try:
        return all(bytes.fromhex(blob) is not None for blob in value)
    except (TypeError, ValueError):
        return False


def _check_references(value: object, requests: int, place: str) -> None:
    if isinstance(value, list):
        for item in value:
            _check_references(item, requests, place)
    elif isinstance(value, dict) and RESULT_REFERENCE in value:
        path = value.get("path", [])
        _need(
            value.keys() <= {RESULT_REFERENCE, "path"}
            and isinstance(path, list)
            and all(_is_int(key) or isinstance(key, str) for key in path),
            place,
            f'a result reference is {{"{RESULT_REFERENCE}": 1, "path": ["tab_id"]}}',
        )
        _need(
            _is_int(value[RESULT_REFERENCE])
            and 1 <= value[RESULT_REFERENCE] <= requests,
            place,
            f"{RESULT_REFERENCE} names a request above this line, counted from 1",
        )
    elif isinstance(value, dict):
        for item in value.values():
            _check_references(item, requests, place)


def _check_step(step: Step, requests: int, first: bool, closed: bool) -> None:
    place, value, options = step.place, step.value, step.options
    _need(not closed or step.verb == "await", place, "only awaits follow a close")
    if step.verb == "hello":
        _need(first, place, "hello is the first step")
        _need(isinstance(value, dict), place, "hello takes the protocol offer")
    elif step.verb == "request":
        _need(isinstance(value, str), place, "request takes an operation name")
        arguments = options.get("arguments", {})
        _need(isinstance(arguments, dict), place, "arguments is an object")
        _check_references(arguments, requests, place)
        _need(_is_int(options.get("deadline_ms", 0)), place, "deadline_ms is a number")
        _need(isinstance(options.get("wait", True), bool), place, "wait is a boolean")
    elif step.verb == "cancel":
        _need(_is_int(value), place, "cancel takes a request id")
    elif step.verb == "await":
        awaits_result = (
            isinstance(value, dict)
            and value.keys() == {"result"}
            and _is_int(value["result"])
        )
        awaits_event = (
            isinstance(value, dict)
            and {"event"} <= value.keys() <= {"event", "data"}
            and isinstance(value["event"], str)
            and isinstance(value.get("data", {}), dict)
        )
        _need(
            awaits_result or awaits_event,
            place,
            'await takes {"result": 3} or {"event": "name", "data": {}}',
        )
        _need(
            not awaits_result or 1 <= value["result"] <= requests,
            place,
            "await names a request above this line, counted from 1",
        )
    elif step.verb == "send":
        _need(isinstance(value, dict), place, "send takes a message object")
    else:
        _need(value is True, place, "close takes true")
    _need(
        _is_hex_list(options.get("attachments_hex", [])),
        place,
        "attachments_hex is a list of hex strings",
    )


def read_text_lines(path: Path) -> list[str]:
    try:
        return path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        raise ScriptError(f"{path}: {error.strerror}") from None
    except ValueError:
        raise ScriptError(f"{path}: not UTF-8 text") from None


def load_steps(path: Path) -> list[Step]:
    lines = read_text_lines(path)
    steps: list[Step] = []
    requests = 0
    closed = False
    for number, line in enumerate(lines, 1):
        if not line.strip():
            continue
        place = f"{path}:{number}"
        try:
            body = parse_json(line)
        except (ValueError, RecursionError):
            body = None
        if not isinstance(body, dict):
            raise ScriptError(f"{place}: a step is one JSON object")
        verbs = [key for key in body if key in STEP_MEMBERS]
        _need(
            len(verbs) == 1,
            place,
            f"a step has exactly one of {', '.join(STEP_MEMBERS)}",
        )
        verb = verbs[0]
        unknown = sorted(body.keys() - {verb} - STEP_MEMBERS[verb])
        _need(not unknown, place, f"a {verb} step has no member {' or '.join(unknown)}")
        step = Step(
            place, verb, body[verb], {key: body[key] for key in body if key != verb}
        )
        _check_step(step, requests, not steps, closed)
        if verb == "request":
            requests += 1
        closed = closed or verb == "close"
        steps.append(step)
    return steps


class Session:
    def __init__(
        self, process: subprocess.Popen[bytes], timeout: float, elapsed: bool
    ) -> None:
        self.process = process
        self.timeout = timeout
        self.started = time.monotonic() if elapsed else None
        self.arrived = threading.Condition()
        self.operations: dict[int, str] = {}
        self.results: dict[int, dict[str, Any]] = {}
        self.events: list[dict[str, Any]] = []
        self.messages = 0
        self.ended = False
        self.malformed = False
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def show(self, line: dict[str, Any]) -> None:
        if self.started is not None:
            line["elapsed_ms"] = int((time.monotonic() - self.started) * 1000)
        sys.stdout.write(compact(line) + "\n")
        sys.stdout.flush()

    def read(self) -> None:
        output = self.process.stdout
        assert output is not None
        try:
            while (arrival := read_message(output)) is not None:
                self.arrive(*arrival)
        except Malformed as problem:
            self.malformed = True
            self.show({"type": "malformed", "detail": str(problem)})
            self.end()
            while output.read(1 << 16):
                pass
        finally:
            self.end()

    def end(self) -> None:
        with self.arrived:
            self.ended = True
            self.arrived.notify_all()

    def arrive(self, message: dict[str, Any], attachments: list[bytes]) -> None:
        request_id = message.get("request_id")
        answered: int | None = (
            request_id
            if message.get("type") == "result" and type(request_id) is int
            else None
        )
        line: dict[str, Any] = {}
        for key, value in message.items():
            line[key] = value
            if (
                key == "request_id"
                and answered in self.operations
                and "operation" not in message
            ):
                line["operation"] = self.operations[answered]
        if attachments:
            line["attachments"] = [
                {"bytes": len(blob), "sha256": hashlib.sha256(blob).hexdigest()}
                for blob in attachments
            ]
        self.show(line)
        with self.arrived:
            if answered is not None:
                self.results.setdefault(answered, message)
            elif message.get("type") == "event":
                self.events.append(message)
            self.messages += 1
            self.arrived.notify_all()

    def wait[Found](
        self, ready: Callable[[], Found | None], place: str, wanted: str
    ) -> Found:
        found: list[Found] = []

        def check() -> bool:
            value = ready()
            if value is not None:
                found.append(value)
            return bool(found) or self.ended

        with self.arrived:
            self.arrived.wait_for(check, self.timeout)
            if found:
                return found[0]
            if self.ended:
                raise Stuck(
                    f"{place}: the adapter wrote no more messages before {wanted}"
                )
            raise Stuck(
                f"{place}: {self.timeout:g} s passed without {wanted}; "
                "--timeout sets the wait"
            )

    def wait_result(self, request_id: int, place: str) -> dict[str, Any]:
        return self.wait(
            lambda: self.results.get(request_id),
            place,
            f"the result of request {request_id}",
        )

    def wait_event(self, name: str, data: Mapping[str, Any], place: str) -> None:
        def take() -> dict[str, Any] | None:
            for index, event in enumerate(self.events):
                if event.get("event") == name and matches(data, event.get("data")):
                    return self.events.pop(index)
            return None

        self.wait(take, place, f"a matching {name} event")

    def send(
        self, place: str, message: Mapping[str, Any], attachments_hex: list[str]
    ) -> None:
        blobs = [bytes.fromhex(blob) for blob in attachments_hex]
        body = {**message, "attachments": len(blobs)} if blobs else message
        data = frame(compact(body).encode("utf-8")) + b"".join(map(frame, blobs))
        try:
            assert self.process.stdin is not None
            self.process.stdin.write(data)
            self.process.stdin.flush()
        except (OSError, ValueError):
            raise Stuck(f"{place}: the adapter no longer reads its input") from None

    def close_input(self) -> None:
        try:
            assert self.process.stdin is not None
            self.process.stdin.close()
        except OSError:
            pass

    def resolve(self, value: Any, place: str) -> Any:
        if isinstance(value, list):
            return [self.resolve(item, place) for item in value]
        if not isinstance(value, dict):
            return value
        if RESULT_REFERENCE not in value:
            return {key: self.resolve(item, place) for key, item in value.items()}
        request_id = value[RESULT_REFERENCE]
        message = self.wait_result(request_id, place)
        if message.get("status") != "succeeded":
            raise Stuck(
                f"{place}: request {request_id} did not succeed, so it has no "
                "result to pass on"
            )
        part: Any = message.get("result")
        for key in value.get("path", []):
            try:
                part = part[key]
            except (KeyError, IndexError, TypeError):
                raise Stuck(
                    f"{place}: the result of request {request_id} has no "
                    + ".".join(map(str, value["path"]))
                ) from None
        return part

    def perform(self, steps: list[Step], source: str, deadline_ms: int) -> None:
        offered = bool(steps) and steps[0].verb == "hello"
        self.send(
            source,
            {"type": "hello", "protocol": steps[0].value if offered else OFFER},
            [],
        )
        self.wait(lambda: self.messages or None, source, "an answer to hello")
        requests = 0
        for step in steps[1:] if offered else steps:
            place, value, options = step.place, step.value, step.options
            attachments_hex = options.get("attachments_hex", [])
            if step.verb == "request":
                requests += 1
                self.operations[requests] = value
                message = {
                    "type": "request",
                    "request_id": requests,
                    "operation": value,
                    "deadline_ms": options.get("deadline_ms", deadline_ms),
                    "arguments": self.resolve(options.get("arguments", {}), place),
                }
                self.send(place, message, attachments_hex)
                if options.get("wait", True):
                    self.wait_result(requests, place)
            elif step.verb == "cancel":
                self.send(place, {"type": "cancel", "request_id": value}, [])
            elif step.verb == "await" and "result" in value:
                self.wait_result(value["result"], place)
            elif step.verb == "await":
                self.wait_event(value["event"], value.get("data", {}), place)
            elif step.verb == "send":
                self.send(place, value, attachments_hex)
            else:
                self.close_input()

    def finish(self) -> None:
        self.close_input()
        self.reader.join(self.timeout)
        try:
            code = self.process.wait(0 if self.reader.is_alive() else self.timeout)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
            self.reader.join(self.timeout)
            raise Stuck(
                f"the adapter still ran {self.timeout:g} s after its input closed, "
                "so it was killed"
            ) from None
        self.reader.join(self.timeout)
        self.show({"type": "exit", "code": code})
        if self.malformed:
            raise Stuck("the adapter's output stopped being messages")


def run(options: argparse.Namespace, command: list[str]) -> int:
    steps = load_steps(options.steps)
    if not command:
        raise ScriptError("run needs the adapter's command after --")
    try:
        process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE
        )
    except OSError as error:
        raise ScriptError(f"cannot start {command[0]}: {error.strerror}") from None
    problems: list[Stuck] = []
    try:
        session = Session(process, options.timeout, options.elapsed)
        try:
            session.perform(steps, str(options.steps), options.deadline_ms)
        except Stuck as stuck:
            problems.append(stuck)
        try:
            session.finish()
        except Stuck as stuck:
            problems.append(stuck)
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


def without(value: Any, names: frozenset[str]) -> Any:
    if isinstance(value, dict):
        return {
            key: without(item, names) for key, item in value.items() if key not in names
        }
    if isinstance(value, list):
        return [without(item, names) for item in value]
    return value


def first_difference(left: Any, right: Any, path: str) -> tuple[str, Any, Any] | None:
    if isinstance(left, dict) and isinstance(right, dict):
        for key in [*left, *(key for key in right if key not in left)]:
            found = first_difference(
                left.get(key, ABSENT),
                right.get(key, ABSENT),
                f"{path}.{key}" if path else key,
            )
            if found is not None:
                return found
        return None
    if isinstance(left, list) and isinstance(right, list):
        for index, (ours, theirs) in enumerate(
            zip_longest(left, right, fillvalue=ABSENT)
        ):
            found = first_difference(ours, theirs, f"{path}[{index}]")
            if found is not None:
                return found
        return None
    if type(left) is type(right) and left == right:
        return None
    return path, left, right


def shown(value: Any) -> str:
    if value is ABSENT:
        return "absent"
    text = compact(value)
    if len(text) <= SHOWN_CHARACTERS:
        return text
    return (
        f"{text[:SHOWN_CHARACTERS]}… and {len(text) - SHOWN_CHARACTERS} more characters"
    )


def read_lines(
    path: Path, names: frozenset[str], skipped: frozenset[str]
) -> list[tuple[str, Any]]:
    lines = read_text_lines(path)
    kept: list[tuple[str, Any]] = []
    for number, line in enumerate(lines, 1):
        if not line.strip():
            continue
        try:
            value = parse_json(line)
        except (ValueError, RecursionError):
            raise ScriptError(f"{path}:{number}: not a JSON line") from None
        if (
            isinstance(value, dict)
            and value.get("type") == "event"
            and value.get("event") in skipped
        ):
            continue
        kept.append((f"{path}:{number}", without(value, names)))
    return kept


def ends(ended: Path, place: str, line: Any, sign: str) -> int:
    print(f"{ended} ends before {place}")
    print(f"{sign} {shown(line)}")
    return 1


def compare(options: argparse.Namespace) -> int:
    names, skipped = frozenset(options.drop), frozenset(options.skip_event)
    left = read_lines(options.left, names, skipped)
    right = read_lines(options.right, names, skipped)
    for index in range(max(len(left), len(right))):
        if index == len(left):
            return ends(options.left, *right[index], "+")
        if index == len(right):
            return ends(options.right, *left[index], "-")
        (our_place, ours), (their_place, theirs) = left[index], right[index]
        found = first_difference(ours, theirs, "")
        if found is not None:
            path, mine, yours = found
            print(f"{our_place} and {their_place} differ at {path or 'the whole line'}")
            print(f"- {shown(mine)}")
            print(f"+ {shown(yours)}")
            return 1
    print(f"no difference in {len(left)} lines")
    return 0


def parser() -> argparse.ArgumentParser:
    root = argparse.ArgumentParser(
        prog="adapter_client.py",
        description="Drive a betake adapter from a file of steps, or compare two runs.",
    )
    modes = root.add_subparsers(dest="mode", required=True)
    runs = modes.add_parser(
        "run",
        usage="adapter_client.py run [options] steps.jsonl -- adapter command",
        description="Start the adapter command, shake hands, perform the steps and "
        "print every message the adapter writes as one JSON line.",
        epilog=STEPS_HELP,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    runs.add_argument("steps", type=Path)
    runs.add_argument(
        "--timeout",
        type=float,
        default=30.0,
        metavar="SECONDS",
        help="how long one wait may take (default 30)",
    )
    runs.add_argument(
        "--deadline-ms",
        type=int,
        default=30000,
        metavar="MS",
        help="the deadline_ms each request carries (default 30000)",
    )
    runs.add_argument(
        "--elapsed",
        action="store_true",
        help="add elapsed_ms, counted from the adapter's start, to every line",
    )
    differs = modes.add_parser(
        "diff",
        description="Print the first difference between two outputs of run. "
        "Exits 0 when there is none and 1 when there is one.",
    )
    differs.add_argument("left", type=Path)
    differs.add_argument("right", type=Path)
    differs.add_argument(
        "--drop",
        action="append",
        default=[],
        metavar="FIELD",
        help="ignore every member of this name, at any depth; repeatable",
    )
    differs.add_argument(
        "--skip-event",
        action="append",
        default=[],
        metavar="EVENT",
        help="ignore every event of this name; repeatable",
    )
    return root


def main(arguments: list[str] | None = None) -> int:
    given = sys.argv[1:] if arguments is None else arguments
    split = given.index("--") if "--" in given else len(given)
    options = parser().parse_args(given[:split])
    try:
        if options.mode == "run":
            return run(options, given[split + 1 :])
        return compare(options)
    except ScriptError as error:
        print(error, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
