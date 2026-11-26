from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from itertools import zip_longest
from pathlib import Path
from typing import Any, Final, cast

from betake.adapter import (
    MAX_FRAME_BYTES,
    AdapterCodec,
    AdapterFrameDecoder,
    AdapterMessage,
    EncodeError,
    Event,
    ProtocolViolation,
    RawMessage,
    Refused,
    Result,
    Violation,
    Welcome,
    encode_message,
)

PROTOCOL: Final = "betake-adapter"
OFFER: Final[Mapping[str, Any]] = {"name": PROTOCOL, "major": 1, "minors": [0]}
LENGTH: Final = struct.Struct(">I")
CODEC: Final = AdapterCodec()
PLAIN_CODEC: Final = AdapterCodec(bindings={})
LIVE_ENVIRONMENT: Final = frozenset(
    {"BETAKE_SOCKET_PATH", "BETAKE_DATA_DIR", "BETAKE_RUNTIME_DIR", "BETAKE_SESSION"}
)
CLIENT_MEMBERS: Final = frozenset({"attachments", "elapsed_ms"})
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

A request step must be valid for the protocol and use a capability the
adapter declared; a send step writes any message as given.

The adapter gets fresh BETAKE_DATA_DIR and BETAKE_RUNTIME_DIR directories,
and no BETAKE_SOCKET_PATH or BETAKE_SESSION, unless --env sets them.
"""


class ScriptError(Exception):
    pass


class Stuck(Exception):
    pass


class Malformed(Exception):
    pass


class Unsendable(Exception):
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


def encode_request(
    message: Mapping[str, Any], blobs: list[bytes], frame_limit: int = MAX_FRAME_BYTES
) -> bytes:
    for blob in blobs:
        if len(blob) > frame_limit:
            raise Unsendable(
                f"attachment of {len(blob)} bytes exceeds the {frame_limit}-byte limit"
            )
    try:
        CODEC.decode(RawMessage(message, tuple(blobs)))
        return encode_message(message, blobs)
    except ProtocolViolation as violation:
        raise Unsendable(violation.detail) from None
    except ValueError as error:
        raise Unsendable(str(error)) from None


def has_reference(value: object) -> bool:
    if isinstance(value, list):
        return any(has_reference(item) for item in value)
    if isinstance(value, dict):
        return RESULT_REFERENCE in value or any(map(has_reference, value.values()))
    return False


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


def _check_step(
    step: Step, requests: int, first: bool, closed: bool, frame_limit: int
) -> None:
    place, value, options = step.place, step.value, step.options
    _need(not closed or step.verb == "await", place, "only awaits follow a close")
    if step.verb == "hello":
        _need(first, place, "hello is the first step")
        _need(isinstance(value, dict), place, "hello takes the protocol offer")
    elif step.verb == "request":
        _need(isinstance(value, str), place, "request takes an operation name")
        _need(
            value in CODEC.schema.requests,
            place,
            f"{value} is no operation of the protocol; a send step writes it anyway",
        )
        arguments = options.get("arguments", {})
        _need(isinstance(arguments, dict), place, "arguments is an object")
        _check_references(arguments, requests, place)
        deadline_ms = options.get("deadline_ms", 1)
        _need(
            _is_int(deadline_ms) and deadline_ms >= 1,
            place,
            "deadline_ms is a positive integer",
        )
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
    if step.verb == "request" and not has_reference(options.get("arguments", {})):
        try:
            encode_request(
                {
                    "type": "request",
                    "request_id": 1,
                    "operation": value,
                    "deadline_ms": options.get("deadline_ms", 1),
                    "arguments": options.get("arguments", {}),
                },
                [bytes.fromhex(blob) for blob in options.get("attachments_hex", [])],
                frame_limit,
            )
        except Unsendable as problem:
            raise ScriptError(
                f"{place}: {problem}; a send step writes it anyway"
            ) from None


def read_text_lines(path: Path) -> list[str]:
    try:
        return path.read_bytes().decode("utf-8").split("\n")
    except OSError as error:
        raise ScriptError(f"{path}: {error.strerror}") from None
    except ValueError:
        raise ScriptError(f"{path}: not UTF-8 text") from None


def load_steps(path: Path, frame_limit: int = MAX_FRAME_BYTES) -> list[Step]:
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
        _check_step(step, requests, not steps, closed, frame_limit)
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
        self.answer: Welcome | Refused | Violation | None = None
        self.final: Refused | Violation | None = None
        self.pending: dict[int, str] = {}
        self.results: dict[int, dict[str, Any]] = {}
        self.events: list[dict[str, Any]] = []
        self.ended = False
        self.malformed = False
        assert process.stdin is not None
        os.set_blocking(process.stdin.fileno(), False)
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
        decoder = AdapterFrameDecoder()
        unfed = bytearray()
        left = 0
        try:
            while chunk := os.read(output.fileno(), 1 << 16):
                unfed.extend(chunk)
                while unfed:
                    if not left:
                        if len(unfed) < LENGTH.size:
                            break
                        left = LENGTH.size + LENGTH.unpack_from(unfed)[0]
                    piece = bytes(unfed[:left])
                    del unfed[:left]
                    left -= len(piece)
                    for raw in decoder.feed(piece):
                        self.arrive(raw)
            if unfed or not decoder.idle:
                raise Malformed("the output ended inside a message")
        except (Malformed, ProtocolViolation, RecursionError) as problem:
            self.malformed = True
            detail = (
                "a message nests too deeply to decode"
                if isinstance(problem, RecursionError)
                else str(problem)
            )
            self.show({"type": "malformed", "detail": detail})
            self.end()
            while output.read(1 << 16):
                pass
        finally:
            self.end()

    def end(self) -> None:
        with self.arrived:
            self.ended = True
            self.arrived.notify_all()

    def decode(self, raw: RawMessage) -> AdapterMessage:
        with self.arrived:
            pending = dict(self.pending)
            answer, final = self.answer, self.final
        kind = raw.message.get("type")
        if final is not None:
            raise Malformed(f"the adapter sent {kind} after {answer_kind(final)}")
        message = CODEC.decode(raw, pending)
        if answer is None and not isinstance(message, (Welcome, Refused, Violation)):
            raise Malformed(f"the first message is {kind}, not welcome or refused")
        if answer is not None and not isinstance(message, (Result, Event, Violation)):
            raise Malformed(f"the adapter sent {kind} after the handshake")
        if isinstance(message, Event) and isinstance(answer, Welcome):
            needed = CODEC.schema.events[message.name].capabilities
            if not set(needed) & set(answer.capabilities):
                raise Malformed(
                    f"the adapter sent {message.name}, which needs "
                    f"{' or '.join(needed)}, a capability it did not declare"
                )
        return message

    def arrive(self, raw: RawMessage) -> None:
        message = self.decode(raw)
        line: dict[str, Any] = {}
        for key, value in raw.message.items():
            line[key] = value
            if key == "request_id" and isinstance(message, Result):
                line["operation"] = message.operation
        if raw.attachments:
            line["attachments"] = [
                {"bytes": len(blob), "sha256": hashlib.sha256(blob).hexdigest()}
                for blob in raw.attachments
            ]
        with self.arrived:
            if self.answer is None:
                self.answer = cast("Welcome | Refused | Violation", message)
            if isinstance(message, (Refused, Violation)):
                self.final = message
            elif isinstance(message, Result):
                del self.pending[message.request_id]
                self.results[message.request_id] = dict(raw.message)
            elif isinstance(message, Event):
                self.events.append(dict(raw.message))
            self.show(line)
            self.arrived.notify_all()

    def wait[Found](
        self, ready: Callable[[], Found | None], place: str, wanted: str
    ) -> Found:
        found: list[Found] = []

        def check() -> bool:
            value = ready()
            if value is not None:
                found.append(value)
            return bool(found) or self.ended or self.final is not None

        with self.arrived:
            self.arrived.wait_for(check, self.timeout)
            if found:
                return found[0]
            if self.final is not None:
                raise Stuck(ended_by_violation(place))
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

    def reap(self) -> None:
        try:
            os.killpg(self.process.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass

    def write(self, place: str, data: bytes) -> None:
        assert self.process.stdin is not None
        unsent = memoryview(data)
        try:
            descriptor = self.process.stdin.fileno()
            while unsent:
                _, ready, _ = select.select([], [descriptor], [], self.timeout)
                if not ready:
                    self.reap()
                    raise Stuck(
                        f"{place}: the adapter read no input for {self.timeout:g} s, "
                        "so it was killed; --timeout sets the wait"
                    )
                with self.arrived:
                    if isinstance(self.final, Violation):
                        raise Stuck(ended_by_violation(place))
                    try:
                        unsent = unsent[os.write(descriptor, unsent) :]
                    except BlockingIOError:
                        pass
        except (OSError, ValueError):
            raise Stuck(f"{place}: the adapter no longer reads its input") from None

    def send(
        self, place: str, message: Mapping[str, Any], attachments_hex: list[str]
    ) -> None:
        blobs = [bytes.fromhex(blob) for blob in attachments_hex]
        body = {**message, "attachments": len(blobs)} if blobs else message
        self.write(
            place, frame(compact(body).encode("utf-8")) + b"".join(map(frame, blobs))
        )

    def taken(self, request_id: int) -> bool:
        with self.arrived:
            return request_id in self.pending or request_id in self.results

    def expect(self, request_id: object, operation: object) -> None:
        if (
            type(request_id) is int
            and isinstance(operation, str)
            and operation in CODEC.schema.requests
            and not self.taken(request_id)
        ):
            with self.arrived:
                self.pending[request_id] = operation

    def check_open(self, place: str) -> None:
        with self.arrived:
            if isinstance(self.final, Violation):
                raise Stuck(ended_by_violation(place))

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

    def shake_hands(self, offer: Any, source: str, steps: int) -> tuple[str, ...]:
        self.send(source, {"type": "hello", "protocol": offer}, [])
        answer = self.wait(lambda: self.answer, source, "an answer to hello")
        if not isinstance(answer, Welcome):
            if steps:
                raise Stuck(
                    f"{source}: the adapter answered the offer with {answer_kind(answer)}, "
                    "so no step ran"
                )
            return ()
        chosen = (PROTOCOL, answer.major)
        offered = (offer.get("name"), offer.get("major"))
        minors = offer.get("minors")
        if (
            chosen != offered
            or not isinstance(minors, list)
            or answer.minor not in minors
        ):
            raise Stuck(
                f"{source}: the welcome chose major {answer.major} minor "
                f"{answer.minor}, which the offer does not hold, so no step ran"
            )
        return answer.capabilities

    def request(
        self,
        step: Step,
        request_id: int,
        deadline_ms: int,
        capabilities: tuple[str, ...],
    ) -> None:
        place, operation, options = step.place, step.value, step.options
        needed = CODEC.schema.requests[operation].capabilities
        if not set(needed) & set(capabilities):
            raise Stuck(
                f"{place}: {operation} needs {' or '.join(needed)}, which the "
                "adapter did not declare; a send step writes it anyway"
            )
        if self.taken(request_id):
            raise Stuck(
                f"{place}: request id {request_id} is taken by a send step above"
            )
        message = {
            "type": "request",
            "request_id": request_id,
            "operation": operation,
            "deadline_ms": options.get("deadline_ms", deadline_ms),
            "arguments": self.resolve(options.get("arguments", {}), place),
        }
        blobs = [bytes.fromhex(blob) for blob in options.get("attachments_hex", [])]
        try:
            data = encode_request(message, blobs)
        except Unsendable as problem:
            raise Stuck(f"{place}: {problem}; a send step writes it anyway") from None
        self.expect(request_id, operation)
        self.write(place, data)
        if options.get("wait", True):
            self.wait_result(request_id, place)

    def perform(self, steps: list[Step], source: str, deadline_ms: int) -> None:
        offered = bool(steps) and steps[0].verb == "hello"
        rest = steps[1:] if offered else steps
        offer = steps[0].value if offered else OFFER
        capabilities = self.shake_hands(offer, source, len(rest))
        requests = 0
        for step in rest:
            place, value, options = step.place, step.value, step.options
            attachments_hex = options.get("attachments_hex", [])
            if step.verb in ("request", "cancel", "send"):
                self.check_open(place)
            if step.verb == "request":
                requests += 1
                self.request(step, requests, deadline_ms, capabilities)
            elif step.verb == "cancel":
                self.send(place, {"type": "cancel", "request_id": value}, [])
            elif step.verb == "await" and "result" in value:
                self.wait_result(value["result"], place)
            elif step.verb == "await":
                self.wait_event(value["event"], value.get("data", {}), place)
            elif step.verb == "send":
                if value.get("type") == "request":
                    self.expect(value.get("request_id"), value.get("operation"))
                self.send(place, value, attachments_hex)
            else:
                self.close_input()

    def finish(self) -> None:
        self.close_input()
        self.reader.join(self.timeout)
        if self.reader.is_alive():
            running = self.process.poll() is None
            self.reap()
            self.reader.join(self.timeout)
            raise Stuck(
                f"the adapter still ran {self.timeout:g} s after its input closed, "
                "so it was killed"
                if running
                else f"the adapter exited, but its output stayed open "
                f"{self.timeout:g} s later, so every process it started was killed"
            )
        try:
            code = self.process.wait(self.timeout)
        except subprocess.TimeoutExpired:
            self.reap()
            self.process.wait()
            raise Stuck(
                f"the adapter still ran {self.timeout:g} s after its input closed, "
                "so it was killed"
            ) from None
        self.reap()
        self.show({"type": "exit", "code": code})
        if self.malformed:
            raise Stuck("the adapter's output stopped being messages")


def answer_kind(answer: Refused | Violation) -> str:
    return "refused" if isinstance(answer, Refused) else "a violation"


def ended_by_violation(place: str) -> str:
    return f"{place}: the adapter sent a violation, which ends the session"


def adapter_environment(given: list[tuple[str, str]], scratch: Path) -> dict[str, str]:
    environment = {
        name: value
        for name, value in os.environ.items()
        if name not in LIVE_ENVIRONMENT
    }
    for name in ("data", "runtime"):
        (scratch / name).mkdir(mode=0o700)
    environment["BETAKE_DATA_DIR"] = str(scratch / "data")
    environment["BETAKE_RUNTIME_DIR"] = str(scratch / "runtime")
    environment.update(given)
    return environment


def run(options: argparse.Namespace, command: list[str]) -> int:
    steps = load_steps(options.steps)
    if not command:
        raise ScriptError("run needs the adapter's command after --")
    scratch = Path(tempfile.mkdtemp(prefix="betake-adapter-"))
    try:
        return drive(options, command, steps, scratch)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


def drive(
    options: argparse.Namespace, command: list[str], steps: list[Step], scratch: Path
) -> int:
    try:
        process = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env=adapter_environment(options.env, scratch),
            process_group=0,
        )
    except OSError as error:
        raise ScriptError(f"cannot start {command[0]}: {error.strerror}") from None
    problems: list[Stuck] = []
    session = Session(process, options.timeout, options.elapsed)
    try:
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
            session.reap()
            process.wait()
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


def canonical(line: Any) -> Any:
    if not isinstance(line, dict) or line.get("type") not in ("result", "event"):
        return line
    shown_attachments = line.get("attachments", [])
    operation, request_id = line.get("operation"), line.get("request_id")
    operations = (
        {request_id: operation}
        if type(request_id) is int and isinstance(operation, str)
        else {}
    )
    if line["type"] == "result" and set(operations.values()).isdisjoint(
        PLAIN_CODEC.schema.requests
    ):
        return line
    client = CLIENT_MEMBERS | ({"operation"} if line["type"] == "result" else set())
    message = {key: value for key, value in line.items() if key not in client}
    placeholders = tuple(str(index).encode() for index in range(len(shown_attachments)))
    try:
        decoded = PLAIN_CODEC.decode(RawMessage(message, placeholders), operations)
        body, out = PLAIN_CODEC.message(decoded)
    except (ProtocolViolation, EncodeError):
        return line
    if out != list(placeholders):
        return line
    return {key: body.get(key, value) for key, value in line.items()}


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


def without_attachment_digests(line: Any) -> Any:
    if not isinstance(line, dict) or not isinstance(line.get("attachments"), list):
        return line
    return {
        **line,
        "attachments": [
            {
                key: value
                for key, value in item.items()
                if key not in ("bytes", "sha256")
            }
            if isinstance(item, dict)
            else item
            for item in line["attachments"]
        ],
    }


def read_lines(
    path: Path,
    names: frozenset[str],
    skipped: frozenset[str],
    ignore_attachment_bytes: bool = False,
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
        normalized = canonical(value)
        if ignore_attachment_bytes:
            normalized = without_attachment_digests(normalized)
        kept.append((f"{path}:{number}", without(normalized, names)))
    return kept


def ends(ended: Path, place: str, line: Any, sign: str) -> int:
    print(f"{ended} ends before {place}")
    print(f"{sign} {shown(line)}")
    return 1


def compare(options: argparse.Namespace) -> int:
    names, skipped = frozenset(options.drop), frozenset(options.skip_event)
    left = read_lines(
        options.left, names, skipped, options.ignore_attachment_bytes
    )
    right = read_lines(
        options.right, names, skipped, options.ignore_attachment_bytes
    )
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


MAX_TIMEOUT_SECONDS: Final[float] = min(threading.TIMEOUT_MAX, 100_000_000.0)


def seconds(text: str) -> float:
    try:
        value = float(text)
    except ValueError:
        value = math.nan
    if not (math.isfinite(value) and 0 < value <= MAX_TIMEOUT_SECONDS):
        raise argparse.ArgumentTypeError(
            f"{text} is not a number of seconds above 0 and at most "
            f"{MAX_TIMEOUT_SECONDS:g}"
        )
    return value


def positive(text: str) -> int:
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError(f"{value} is not a positive integer")
    return value


def assignment(text: str) -> tuple[str, str]:
    name, equals, value = text.partition("=")
    if not name or not equals:
        raise argparse.ArgumentTypeError(f"{text} is not NAME=VALUE")
    return name, value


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
        type=seconds,
        default=30.0,
        metavar="SECONDS",
        help="how long one wait may take (default 30)",
    )
    runs.add_argument(
        "--deadline-ms",
        type=positive,
        default=30000,
        metavar="MS",
        help="the deadline_ms each request carries (default 30000)",
    )
    runs.add_argument(
        "--env",
        action="append",
        default=[],
        type=assignment,
        metavar="NAME=VALUE",
        help="set a variable for the adapter; repeatable",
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
    differs.add_argument(
        "--ignore-attachment-bytes",
        action="store_true",
        help="ignore attachment bytes and sha256 so images compare by dimensions and marks",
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
