from __future__ import annotations

import asyncio
import base64
import contextlib
import hashlib
import hmac
import itertools
import json
import math
import re
import secrets
import struct
import time
import unicodedata
from collections import deque
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from importlib import resources
from typing import Final, NamedTuple, Protocol, cast

from .driver import (
    DriverBox,
    DriverFrame,
    DriverPoint,
    FilledLogin,
    FocusedField,
    ForwardedInput,
    HistoryDirection,
    KeyPress,
    KeyStroke,
    LoadState,
    PanGesture,
    PanPhase,
    PastedText,
    PathPoint,
    PointerAim,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    SemanticDriver,
    TextEntry,
    WheelTurn,
)
from .handoff_window import VIEWER_GRACE_SECONDS, WindowFit, parse_viewer_report
from .registry import POINTER_COORDINATE_LIMIT

LOOPBACK_HOST: Final = "127.0.0.1"
TOKEN_BYTES: Final = 32
HANDOFF_PATH: Final = re.compile(
    r"/h/(?P<name>[A-Za-z0-9_-]{1,128})/(?P<resource>|viewer\.js|input\.js|viewer\.css|ws)"
    r"(?:\?(?P<query>[^#]*))?"
)
VIEWER_QUERY: Final = re.compile(r"viewer=(?P<viewer>[0-9a-f]{32})")
MAX_SUPERSEDED: Final = 32
NAMED_KEYS: Final[frozenset[str]] = frozenset(
    {
        "Alt",
        "ArrowDown",
        "ArrowLeft",
        "ArrowRight",
        "ArrowUp",
        "Backspace",
        "CapsLock",
        "Control",
        "Delete",
        "End",
        "Enter",
        "Escape",
        "Home",
        "Insert",
        "Meta",
        "PageDown",
        "PageUp",
        "Shift",
        "Tab",
        *(f"F{number}" for number in range(1, 13)),
    }
)
MAX_TEXT_CHARS: Final = 2_048
MAX_PASTE_CHARS: Final = 2_048
PASTED_CONTROLS: Final = frozenset("\t\n\r")
MAX_FILL_CHARS: Final = 1_024
FILLED_SLOTS: Final = ("username", "password", "code")
MAX_CLICKS: Final = 3
MAX_KEY_STROKES: Final = 256
MAX_PATH_POINTS: Final = 128
MAX_PATH_SPAN_MS: Final = 1000 / 30
FAST_POINTER_GAP_MS: Final = 1000 / 1000
_TIMESTAMP_LIMIT_MS: Final = 1e12
PENDING_INPUTS: Final = 256
_REQUEST_HEAD_BYTES: Final = 8_192
_REQUEST_HEAD_SECONDS: Final = 10.0
_MESSAGE_BYTES: Final = 16_384
_VIEWER_CLOSE_SECONDS: Final = 2.0
INPUT_DRAIN_SECONDS: Final = 3.0
_WEBSOCKET_GUID: Final = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
_FRAME_HEADER: Final = struct.Struct(">II")
_CLOSE_NORMAL: Final = 1000
_CLOSE_PROTOCOL: Final = 1002
_CLOSE_UNSUPPORTED: Final = 1003
_CLOSE_TOO_BIG: Final = 1009
_CLOSE_REPLACED: Final = 4002
_VIEWER_ASSETS: Final[dict[str, tuple[str, str]]] = {
    "": ("handoff_viewer.html", "text/html; charset=utf-8"),
    "viewer.js": ("handoff_viewer.js", "text/javascript; charset=utf-8"),
    "input.js": ("handoff_input.js", "text/javascript; charset=utf-8"),
    "viewer.css": ("handoff_viewer.css", "text/css; charset=utf-8"),
}
_REASONS: Final[dict[int, str]] = {
    101: "Switching Protocols",
    200: "OK",
    400: "Bad Request",
    403: "Forbidden",
    404: "Not Found",
    405: "Method Not Allowed",
    409: "Conflict",
    421: "Misdirected Request",
}


class HandoffOutcome(StrEnum):
    TAKEN_BACK = "taken_back"
    TIMED_OUT = "timed_out"
    CLOSED = "closed"


@dataclass(frozen=True)
class HistoryStep:
    direction: HistoryDirection


class PasteMiss(StrEnum):
    TOO_LONG = "too_long"
    CHARACTERS = "characters"
    NOT_TAKEN = "not_taken"


def _new_token() -> str:
    return secrets.token_urlsafe(TOKEN_BYTES)


def _new_ending() -> asyncio.Future[HandoffOutcome]:
    return asyncio.get_running_loop().create_future()


@dataclass(eq=False)
class Handoff:
    tab_id: str
    site: str
    reason: str
    clock: Callable[[], float] = field(default=time.monotonic, repr=False)
    name: str = field(default_factory=_new_token, repr=False)
    view_fallback: str | None = None
    ending: asyncio.Future[HandoffOutcome] = field(
        default_factory=_new_ending, repr=False
    )
    input_at: float | None = field(default=None, repr=False)
    forwarding: bool = field(default=False, repr=False)

    def finish(self, outcome: HandoffOutcome) -> None:
        if not self.ending.done():
            self.ending.set_result(outcome)

    def note_input(self) -> None:
        self.input_at = self.clock()

    def active(self, window_seconds: float) -> bool:
        return self.forwarding or (
            self.input_at is not None and self.clock() - self.input_at < window_seconds
        )


class HandoffView(Protocol):
    def viewing(self, handoff: Handoff) -> bool: ...

    def start(self) -> None: ...

    def refusal(self) -> str | None: ...

    async def admit(self, handoff: Handoff) -> str | None: ...

    def entry(self, handoff: Handoff) -> ViewEntry: ...

    def status(self) -> dict[str, object]: ...

    async def revoke(self, handoff: Handoff) -> None: ...

    async def close(self) -> None: ...


def _finite(value: object, limit: float) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    number = float(value)
    if not math.isfinite(number) or abs(number) > limit:
        return None
    return number


def _point(message: dict[str, object]) -> DriverPoint | None:
    x = _finite(message.get("x"), POINTER_COORDINATE_LIMIT)
    y = _finite(message.get("y"), POINTER_COORDINATE_LIMIT)
    if x is None or y is None or x < 0 or y < 0:
        return None
    return DriverPoint(x, y)


def _path(message: dict[str, object]) -> PointerPath | None:
    entries = message.get("points")
    if not isinstance(entries, list) or not 0 < len(entries) <= MAX_PATH_POINTS:
        return None
    samples: list[PathPoint] = []
    for entry in entries:
        if not isinstance(entry, dict):
            return None
        point = _point(entry)
        stamp = _finite(entry.get("t"), _TIMESTAMP_LIMIT_MS)
        if point is None or stamp is None:
            return None
        samples.append(PathPoint(point, stamp))
    return PointerPath(tuple(samples))


def _timed(event: PointerMove | PointerPath) -> list[tuple[DriverPoint, float | None]]:
    if isinstance(event, PointerMove):
        return [(event.point, None)]
    return [(sample.point, sample.at_ms) for sample in event.points]


def _gaps(timed: Sequence[tuple[DriverPoint, float | None]]) -> list[float]:
    gaps: list[float] = []
    latest = timed[0][1]
    for _, stamp in timed[1:]:
        if latest is None or stamp is None:
            gaps.append(FAST_POINTER_GAP_MS)
            latest = stamp
        else:
            gaps.append(max(0.0, stamp - latest))
            latest = max(latest, stamp)
    return gaps


def wheel_run(turns: Sequence[WheelTurn]) -> WheelTurn:
    return WheelTurn(
        turns[0].point,
        DriverPoint(
            math.fsum(turn.delta.x for turn in turns),
            math.fsum(turn.delta.y for turn in turns),
        ),
    )


def pan_run(pans: Sequence[PanGesture]) -> PanGesture:
    return PanGesture(
        pans[0].point,
        PanPhase.UPDATE,
        DriverPoint(
            math.fsum(pan.delta.x for pan in pans),
            math.fsum(pan.delta.y for pan in pans),
        ),
    )


def _within_limit(total: DriverPoint) -> bool:
    return max(abs(total.x), abs(total.y)) <= POINTER_COORDINATE_LIMIT


def joins_run(run: Sequence[ForwardedInput], queued: ForwardedInput) -> bool:
    head = run[0]
    if isinstance(head, (PointerMove, PointerPath)):
        return isinstance(queued, (PointerMove, PointerPath))
    if isinstance(head, WheelTurn) and isinstance(queued, WheelTurn):
        return queued.point == head.point and _within_limit(
            wheel_run([*cast("Sequence[WheelTurn]", run), queued]).delta
        )
    if isinstance(head, PanGesture) and isinstance(queued, PanGesture):
        return (
            head.phase is PanPhase.UPDATE
            and queued.phase is PanPhase.UPDATE
            and queued.point == head.point
            and _within_limit(
                pan_run([*cast("Sequence[PanGesture]", run), queued]).delta
            )
        )
    return False


def replaces_aim(head: ForwardedInput, queued: ForwardedInput) -> bool:
    if not isinstance(head, PointerAim):
        return False
    if isinstance(queued, PointerPress):
        return queued.pressed
    if isinstance(queued, PanGesture):
        return queued.phase is PanPhase.BEGIN
    return isinstance(queued, (PointerAim, PointerTap))


def merged_run(run: Sequence[ForwardedInput]) -> ForwardedInput:
    head = run[0]
    if isinstance(head, (PointerMove, PointerPath)):
        return motion_run(cast("Sequence[PointerMove | PointerPath]", run))
    if len(run) > 1 and isinstance(head, WheelTurn):
        return wheel_run(cast("Sequence[WheelTurn]", run))
    if len(run) > 1 and isinstance(head, PanGesture):
        return pan_run(cast("Sequence[PanGesture]", run))
    assert len(run) == 1, run
    return head


def motion_run(motion: Sequence[PointerMove | PointerPath]) -> ForwardedInput:
    if len(motion) == 1 and isinstance(motion[0], PointerMove):
        return motion[0]
    timed = [sample for event in motion for sample in _timed(event)]
    gaps = _gaps(timed)
    if (span := sum(gaps)) > MAX_PATH_SPAN_MS:
        gaps = [
            max(gap * MAX_PATH_SPAN_MS / span, min(gap, FAST_POINTER_GAP_MS))
            for gap in gaps
        ]
    return PointerPath(
        tuple(
            PathPoint(point, round(offset, 3))
            for (point, _), offset in zip(
                timed, itertools.accumulate(gaps, initial=0.0), strict=True
            )
        )
    )


def forwardable_key(key: object) -> str | None:
    if not isinstance(key, str):
        return None
    if key in NAMED_KEYS or (len(key) == 1 and " " <= key <= "~"):
        return key
    return None


def _entered_text(text: object) -> str | None:
    if (
        not isinstance(text, str)
        or not 0 < len(text) <= MAX_TEXT_CHARS
        or any(ord(character) < 0x20 or ord(character) == 0x7F for character in text)
    ):
        return None
    return text


def _unpastable(character: str) -> bool:
    code = ord(character)
    return (
        (code < 0x20 and character not in PASTED_CONTROLS)
        or code == 0x7F
        or 0xD800 <= code <= 0xDFFF
    )


def _pasted_text(text: object, chord: object) -> PastedText | PasteMiss | None:
    if not isinstance(text, str) or not text or not isinstance(chord, bool):
        return None
    if len(text) > MAX_PASTE_CHARS:
        return PasteMiss.TOO_LONG
    if any(_unpastable(character) for character in text):
        return PasteMiss.CHARACTERS
    return PastedText(text, chord=chord)


def _filled_value(value: object) -> str | None:
    if (
        not isinstance(value, str)
        or not 0 < len(value) <= MAX_FILL_CHARS
        or any(unicodedata.category(character) == "Cc" for character in value)
    ):
        return None
    return value


def _filled_login(message: dict[str, object]) -> FilledLogin | None:
    given = {slot: message[slot] for slot in FILLED_SLOTS if slot in message}
    values = {slot: _filled_value(value) for slot, value in given.items()}
    if not values or None in values.values():
        return None
    return FilledLogin(
        values.get("username"), values.get("password"), values.get("code")
    )


def _count(value: object, limit: int) -> int | None:
    if isinstance(value, bool) or not isinstance(value, int) or not 1 <= value <= limit:
        return None
    return value


def _button(message: dict[str, object]) -> PointerButton | None:
    try:
        return PointerButton(message.get("button", PointerButton.LEFT.value))
    except ValueError:
        return None


def _delta(message: dict[str, object]) -> DriverPoint | None:
    dx = _finite(message.get("dx"), POINTER_COORDINATE_LIMIT)
    dy = _finite(message.get("dy"), POINTER_COORDINATE_LIMIT)
    if dx is None or dy is None:
        return None
    return DriverPoint(dx, dy)


def _key_stroke(message: dict[str, object]) -> KeyStroke | None:
    key = forwardable_key(message.get("key"))
    count = _count(message.get("count", 1), MAX_KEY_STROKES)
    if key is None or count is None:
        return None
    return KeyStroke(key, count)


def _history_step(message: dict[str, object]) -> HistoryStep | None:
    try:
        return HistoryStep(HistoryDirection(message.get("direction")))
    except ValueError:
        return None


def parse_viewer_message(
    payload: str,
) -> ForwardedInput | HistoryStep | PasteMiss | None:
    try:
        message = json.loads(payload)
    except ValueError:
        return None
    if not isinstance(message, dict):
        return None
    kind = message.get("type")
    if kind == "text":
        text = _entered_text(message.get("text"))
        return None if text is None else TextEntry(text)
    if kind == "paste":
        return _pasted_text(message.get("text"), message.get("chord", False))
    if kind == "fill":
        return _filled_login(message)
    if kind == "moves":
        return _path(message)
    if kind in {"keydown", "keyup"}:
        key = forwardable_key(message.get("key"))
        return None if key is None else KeyPress(key, kind == "keydown")
    if kind == "key":
        return _key_stroke(message)
    if kind == "history":
        return _history_step(message)
    point = _point(message)
    if point is None:
        return None
    if kind == "move":
        return PointerMove(point)
    if kind == "aim":
        return PointerAim(point)
    if kind == "wheel":
        delta = _delta(message)
        return None if delta is None else WheelTurn(point, delta)
    if kind == "pan":
        delta = _delta(message)
        try:
            phase = PanPhase(message.get("phase"))
        except ValueError:
            return None
        return None if delta is None else PanGesture(point, phase, delta)
    if kind in {"down", "up", "tap"}:
        button = _button(message)
        clicks = _count(message.get("clicks", 1), MAX_CLICKS)
        if button is None or clicks is None:
            return None
        if kind == "tap":
            return PointerTap(point, button, clicks)
        return PointerPress(point, button, kind == "down", clicks)
    return None


def _rect(box: DriverBox | None) -> dict[str, float] | None:
    if box is None:
        return None
    return {"x": box.x, "y": box.y, "width": box.width, "height": box.height}


def field_message(field: FocusedField) -> dict[str, object]:
    return {
        "type": "field",
        "editable": field.editable,
        "password": field.password,
        "rect": _rect(field.box),
        "caret": _rect(field.caret),
        "login": field.login.value,
        "paired": field.paired,
    }


def paste_miss_message(miss: PasteMiss) -> dict[str, object]:
    return {"type": "paste_missed", "reason": miss.value}


def moves_focus(event: ForwardedInput) -> bool:
    if isinstance(event, PointerPress):
        return not event.pressed
    if isinstance(event, PanGesture):
        return event.phase is PanPhase.END
    return isinstance(
        event, (PointerTap, TextEntry, PastedText, FilledLogin, KeyStroke, KeyPress)
    )


def answers_press(event: ForwardedInput) -> bool:
    return isinstance(event, PointerTap) or (
        isinstance(event, PointerPress) and not event.pressed
    )


FieldReport = Callable[[dict[str, object]], Awaitable[None]]


ViewerEvent = ForwardedInput | HistoryStep | PasteMiss | None


async def _report_field(
    driver: SemanticDriver,
    handoff: Handoff,
    report: FieldReport,
    last: list[object],
    pressed: bool,
) -> None:
    with contextlib.suppress(Exception):
        message = field_message(await driver.focused_field(handoff.tab_id))
        if pressed or last != [message]:
            last[:] = [message]
            await report({**message, "pressed": pressed})


async def _traverse(driver: SemanticDriver, tab_id: str, step: HistoryStep) -> None:
    with contextlib.suppress(Exception):
        await driver.traverse_history(
            tab_id, step.direction, wait_until=LoadState.DOM_CONTENT_LOADED
        )


async def _report_miss(report: FieldReport | None, miss: PasteMiss) -> None:
    if report is not None:
        with contextlib.suppress(Exception):
            await report(paste_miss_message(miss))


@dataclass
class _Pressed:
    keys: dict[str, None] = field(default_factory=dict)
    buttons: dict[PointerButton, DriverPoint] = field(default_factory=dict)

    def note(self, event: ForwardedInput) -> None:
        if isinstance(event, KeyPress):
            self.keys.pop(event.key, None)
            if event.pressed:
                self.keys[event.key] = None
        elif isinstance(event, PointerPress):
            self.buttons.pop(event.button, None)
            if event.pressed:
                self.buttons[event.button] = event.point

    def releases(self) -> list[ForwardedInput]:
        keys = [KeyPress(key, pressed=False) for key in reversed(self.keys)]
        buttons = [
            PointerPress(point, button, pressed=False)
            for button, point in self.buttons.items()
        ]
        self.keys.clear()
        self.buttons.clear()
        return [*keys, *buttons]


async def forward_viewer_input(
    driver: SemanticDriver,
    handoff: Handoff,
    pending: asyncio.Queue[ViewerEvent],
    report: FieldReport | None = None,
) -> None:
    held: list[ViewerEvent] = []
    reported: list[object] = []
    pressed = _Pressed()
    traversals: set[asyncio.Task[None]] = set()
    unreported = False
    unanswered = False
    try:
        while True:
            if unreported and report is not None and not held and pending.empty():
                unreported = False
                await _report_field(driver, handoff, report, reported, unanswered)
                unanswered = False
            event = held.pop() if held else await pending.get()
            if event is None:
                for release in pressed.releases():
                    with contextlib.suppress(Exception):
                        await driver.forward_input(handoff.tab_id, release)
                return
            if isinstance(event, PasteMiss):
                await _report_miss(report, event)
                continue
            if isinstance(event, HistoryStep):
                handoff.note_input()
                traversal = asyncio.Task(
                    _traverse(driver, handoff.tab_id, event),
                    loop=asyncio.get_running_loop(),
                    eager_start=True,
                )
                traversals.add(traversal)
                traversal.add_done_callback(traversals.discard)
                continue
            run: list[ForwardedInput] = [event]
            while not pending.empty():
                queued = pending.get_nowait()
                if isinstance(queued, ForwardedInput) and replaces_aim(run[0], queued):
                    run = [queued]
                    continue
                if not isinstance(queued, ForwardedInput) or not joins_run(run, queued):
                    held.append(queued)
                    break
                run.append(queued)
            event = merged_run(run)
            handoff.note_input()
            handoff.forwarding = True
            forwarded = False
            try:
                with contextlib.suppress(Exception):
                    await driver.forward_input(handoff.tab_id, event)
                    forwarded = True
                    pressed.note(event)
            finally:
                handoff.forwarding = False
                handoff.note_input()
            if not forwarded and isinstance(event, PastedText):
                await _report_miss(report, PasteMiss.NOT_TAKEN)
            unreported = unreported or moves_focus(event)
            unanswered = unanswered or answers_press(event)
    finally:
        for traversal in traversals:
            traversal.cancel()
        await asyncio.gather(*traversals, return_exceptions=True)


async def finish_forwarding(
    forwarder: asyncio.Future[None], pending: asyncio.Queue[ViewerEvent]
) -> None:
    if forwarder.done():
        return
    with contextlib.suppress(TimeoutError):
        async with asyncio.timeout(INPUT_DRAIN_SECONDS):
            await pending.put(None)
            await asyncio.wait({forwarder})


def _is_ping(payload: str) -> bool:
    try:
        return json.loads(payload) == {"type": "ping"}
    except ValueError:
        return False


@dataclass(frozen=True)
class _Request:
    method: str
    target: str
    headers: dict[str, str]


class _BadRequest(Exception):
    pass


def _parse_head(head: bytes) -> _Request:
    try:
        text = head.decode("ascii")
    except UnicodeDecodeError as error:
        raise _BadRequest from error
    lines = text.split("\r\n")
    parts = lines[0].split(" ")
    if len(parts) != 3 or parts[2] not in {"HTTP/1.1", "HTTP/1.0"}:
        raise _BadRequest
    headers: dict[str, str] = {}
    for line in lines[1:]:
        if not line:
            continue
        name, separator, value = line.partition(":")
        name = name.strip().lower()
        if not separator or not name or name in headers:
            raise _BadRequest
        headers[name] = value.strip()
    return _Request(parts[0], parts[1], headers)


def _accept_key(key: str) -> str | None:
    try:
        decoded = base64.b64decode(key, validate=True)
    except ValueError:
        return None
    if len(decoded) != 16:
        return None
    digest = hashlib.sha1((key + _WEBSOCKET_GUID).encode("ascii")).digest()
    return base64.b64encode(digest).decode("ascii")


def _header_tokens(value: str | None) -> frozenset[str]:
    if value is None:
        return frozenset()
    return frozenset(part.strip().lower() for part in value.split(","))


class _ViewerSocket:
    def __init__(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter):
        self._reader = reader
        self._writer = writer
        self._send_lock = asyncio.Lock()
        self._closed = False

    async def _send(self, opcode: int, payload: bytes) -> None:
        length = len(payload)
        if length < 126:
            header = struct.pack(">BB", 0x80 | opcode, length)
        elif length < 1 << 16:
            header = struct.pack(">BBH", 0x80 | opcode, 126, length)
        else:
            header = struct.pack(">BBQ", 0x80 | opcode, 127, length)
        async with self._send_lock:
            if self._closed and opcode != 0x8:
                return
            self._writer.write(header + payload)
            await self._writer.drain()

    async def send_text(self, message: dict[str, object]) -> None:
        await self._send(0x1, json.dumps(message, separators=(",", ":")).encode())

    async def send_frame(self, frame: DriverFrame) -> None:
        await self._send(
            0x2, _FRAME_HEADER.pack(frame.width, frame.height) + frame.jpeg
        )

    async def close(self, code: int = _CLOSE_NORMAL) -> None:
        if self._closed:
            return
        self._closed = True
        with contextlib.suppress(ConnectionError, RuntimeError):
            await self._send(0x8, struct.pack(">H", code))

    async def receive(self) -> str | None:
        while True:
            first, second = await self._reader.readexactly(2)
            opcode = first & 0x0F
            length = second & 0x7F
            if first & 0x70 or not first & 0x80 or not second & 0x80:
                await self.close(_CLOSE_PROTOCOL)
                return None
            if length == 126:
                (length,) = struct.unpack(">H", await self._reader.readexactly(2))
            elif length == 127:
                (length,) = struct.unpack(">Q", await self._reader.readexactly(8))
            if length > _MESSAGE_BYTES or (opcode >= 0x8 and length > 125):
                await self.close(_CLOSE_TOO_BIG)
                return None
            mask = await self._reader.readexactly(4)
            masked = await self._reader.readexactly(length)
            payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(masked))
            if opcode == 0x8:
                await self.close()
                return None
            if opcode == 0x9:
                await self._send(0xA, payload)
                continue
            if opcode == 0xA:
                continue
            if opcode != 0x1:
                await self.close(_CLOSE_UNSUPPORTED)
                return None
            try:
                return payload.decode("utf-8")
            except UnicodeDecodeError:
                await self.close(_CLOSE_PROTOCOL)
                return None


@dataclass(eq=False)
class _Viewer:
    task: asyncio.Task[None]
    replaced: asyncio.Event
    identity: str | None
    resumed: bool = False


class ViewEntry(NamedTuple):
    link: str | None
    unavailable: str | None
    warning: str | None = None


class HandoffServer:
    def __init__(
        self, driver: SemanticDriver, grace_seconds: float = VIEWER_GRACE_SECONDS
    ) -> None:
        self._driver = driver
        self._grace_seconds = grace_seconds
        self._server: asyncio.Server | None = None
        self._port = 0
        self._handoffs: list[Handoff] = []
        self._fits: dict[Handoff, WindowFit] = {}
        self._viewers: dict[Handoff, _Viewer] = {}
        self._superseded: dict[Handoff, deque[str]] = {}
        self._connections: set[asyncio.Task[None]] = set()

    @property
    def serving(self) -> bool:
        return self._server is not None

    def viewing(self, handoff: Handoff) -> bool:
        return handoff in self._viewers

    def start(self) -> None:
        pass

    def refusal(self) -> str | None:
        return None

    def status(self) -> dict[str, object]:
        return {"mode": "local"}

    async def admit(self, handoff: Handoff) -> str:
        if self._server is None:
            self._server = await asyncio.start_server(
                self._accept, LOOPBACK_HOST, 0, limit=_REQUEST_HEAD_BYTES
            )
            self._port = self._server.sockets[0].getsockname()[1]
        self._handoffs.append(handoff)
        self._fits[handoff] = WindowFit(
            self._driver, handoff.tab_id, self._grace_seconds
        )
        return self._link(handoff)

    def entry(self, handoff: Handoff) -> ViewEntry:
        if handoff not in self._handoffs:
            return ViewEntry(None, None)
        return ViewEntry(self._link(handoff), None)

    async def revoke(self, handoff: Handoff) -> None:
        if handoff in self._handoffs:
            self._handoffs.remove(handoff)
        self._superseded.pop(handoff, None)
        viewer = self._viewers.get(handoff)
        if viewer is not None:
            task = viewer.task
            done, _ = await asyncio.wait(
                {task}, timeout=INPUT_DRAIN_SECONDS + _VIEWER_CLOSE_SECONDS
            )
            if not done:
                task.cancel()
                await asyncio.gather(task, return_exceptions=True)
        fit = self._fits.pop(handoff, None)
        if fit is not None:
            await fit.restore()
        if not self._handoffs:
            await self.close()

    async def close(self) -> None:
        for handoff in tuple(self._handoffs):
            handoff.finish(HandoffOutcome.CLOSED)
        self._handoffs.clear()
        self._superseded.clear()
        server, self._server = self._server, None
        if server is not None:
            server.close()
        connections = tuple(self._connections)
        for connection in connections:
            connection.cancel()
        await asyncio.gather(*connections, return_exceptions=True)
        fits = tuple(self._fits.values())
        self._fits.clear()
        for fit in fits:
            await fit.restore()
        if server is not None:
            await server.wait_closed()

    @property
    def _authority(self) -> str:
        return f"{LOOPBACK_HOST}:{self._port}"

    @property
    def _origin(self) -> str:
        return f"http://{self._authority}"

    def _link(self, handoff: Handoff) -> str:
        return f"{self._origin}/h/{handoff.name}/"

    def _handoff_named(self, name: str) -> Handoff | None:
        found: Handoff | None = None
        presented = name.encode("ascii")
        for handoff in self._handoffs:
            if hmac.compare_digest(handoff.name.encode("ascii"), presented):
                found = handoff
        return found

    def _accept(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        connection = asyncio.ensure_future(self._serve(reader, writer))
        self._connections.add(connection)
        connection.add_done_callback(self._connections.discard)

    async def _serve(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            with contextlib.suppress(Exception):
                await self._respond(reader, writer)
        finally:
            writer.close()
            try:
                async with asyncio.timeout(_VIEWER_CLOSE_SECONDS):
                    with contextlib.suppress(ConnectionError):
                        await writer.wait_closed()
            except TimeoutError:
                writer.transport.abort()

    async def _respond(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            head = await asyncio.wait_for(
                reader.readuntil(b"\r\n\r\n"), _REQUEST_HEAD_SECONDS
            )
            request = _parse_head(head[:-4])
        except (asyncio.LimitOverrunError, ValueError, _BadRequest):
            await self._reply(writer, 400)
            return
        if request.headers.get("host") != self._authority:
            await self._reply(writer, 421)
            return
        if request.method != "GET":
            await self._reply(writer, 405)
            return
        match = HANDOFF_PATH.fullmatch(request.target)
        handoff = None if match is None else self._handoff_named(match["name"])
        if match is None or handoff is None:
            await self._reply(writer, 404)
            return
        resource = match["resource"]
        if resource != "ws":
            name, content_type = _VIEWER_ASSETS[resource]
            body = resources.files(__package__).joinpath(name).read_bytes()
            await self._reply(writer, 200, body, content_type)
            return
        await self._upgrade(handoff, request, match["query"], reader, writer)

    async def _upgrade(
        self,
        handoff: Handoff,
        request: _Request,
        query: str | None,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
    ) -> None:
        if request.headers.get("origin") != self._origin:
            await self._reply(writer, 403)
            return
        presented = None if query is None else VIEWER_QUERY.fullmatch(query)
        if query is not None and presented is None:
            await self._reply(writer, 400)
            return
        identity = None if presented is None else presented["viewer"]
        accept = _accept_key(request.headers.get("sec-websocket-key", ""))
        if (
            accept is None
            or request.headers.get("upgrade", "").lower() != "websocket"
            or "upgrade" not in _header_tokens(request.headers.get("connection"))
            or request.headers.get("sec-websocket-version") != "13"
        ):
            await self._reply(writer, 400)
            return
        if handoff.ending.done():
            await self._reply(writer, 409)
            return
        superseded = self._superseded.setdefault(handoff, deque(maxlen=MAX_SUPERSEDED))
        if identity is not None and identity in superseded:
            await self._switch(writer, accept)
            refused = _ViewerSocket(reader, writer)
            with contextlib.suppress(ConnectionError, RuntimeError):
                await refused.send_text({"type": "replaced"})
            await refused.close(_CLOSE_REPLACED)
            return
        task = asyncio.current_task()
        assert task is not None
        viewer = _Viewer(task, asyncio.Event(), identity)
        earlier = self._viewers.get(handoff)
        self._viewers[handoff] = viewer
        try:
            if earlier is not None:
                earlier.resumed = identity is not None and earlier.identity == identity
                if not earlier.resumed and earlier.identity is not None:
                    superseded.append(earlier.identity)
                await self._replace(earlier)
            await self._switch(writer, accept)
            await self._view(handoff, _ViewerSocket(reader, writer), viewer)
        finally:
            current = self._viewers.get(handoff)
            if current is not None and current.task is task:
                del self._viewers[handoff]

    @staticmethod
    async def _switch(writer: asyncio.StreamWriter, accept: str) -> None:
        writer.write(
            (
                "HTTP/1.1 101 Switching Protocols\r\n"
                "Upgrade: websocket\r\n"
                "Connection: Upgrade\r\n"
                f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
            ).encode("ascii")
        )
        await writer.drain()

    @staticmethod
    async def _replace(earlier: _Viewer) -> None:
        earlier.replaced.set()
        done, _ = await asyncio.wait({earlier.task}, timeout=_VIEWER_CLOSE_SECONDS)
        if not done:
            earlier.task.cancel()
            await asyncio.gather(earlier.task, return_exceptions=True)

    async def _view(
        self, handoff: Handoff, socket: _ViewerSocket, viewer: _Viewer
    ) -> None:
        replaced = viewer.replaced
        latest: list[DriverFrame] = []
        frame_ready = asyncio.Event()

        def on_frame(frame: DriverFrame) -> None:
            latest[:] = [frame]
            frame_ready.set()

        async def send_frames() -> None:
            while True:
                await frame_ready.wait()
                frame_ready.clear()
                if latest:
                    await socket.send_frame(latest.pop())

        pending: asyncio.Queue[ViewerEvent] = asyncio.Queue(PENDING_INPUTS)
        fit = self._fits.get(handoff)

        async def read_input() -> None:
            with contextlib.suppress(OSError, EOFError):
                while (payload := await socket.receive()) is not None:
                    if _is_ping(payload):
                        await socket.send_text({"type": "pong"})
                        continue
                    area = parse_viewer_report(payload)
                    if area is not None:
                        if fit is not None:
                            fit.report(area)
                        continue
                    parsed = parse_viewer_message(payload)
                    if parsed is not None:
                        await pending.put(parsed)
            await pending.put(None)

        await socket.send_text(
            {
                "type": "handoff",
                "site": handoff.site,
                "reason": handoff.reason,
                "named_keys": sorted(NAMED_KEYS),
                "path_points": MAX_PATH_POINTS,
            }
        )
        if fit is not None:
            fit.viewer_present()
        try:
            async with self._driver.stream_tab(handoff.tab_id, on_frame):
                sender = asyncio.ensure_future(send_frames())
                reader = asyncio.ensure_future(read_input())
                forwarder = asyncio.ensure_future(
                    forward_viewer_input(
                        self._driver, handoff, pending, socket.send_text
                    )
                )
                superseded = asyncio.ensure_future(replaced.wait())
                tasks = (sender, reader, forwarder, superseded)
                try:
                    await asyncio.wait(
                        {sender, forwarder, superseded, handoff.ending},
                        return_when=asyncio.FIRST_COMPLETED,
                    )
                    if handoff.ending.done():
                        reader.cancel()
                        await asyncio.gather(reader, return_exceptions=True)
                        await finish_forwarding(forwarder, pending)
                finally:
                    for task in tasks:
                        task.cancel()
                    await asyncio.gather(*tasks, return_exceptions=True)
        finally:
            if fit is not None:
                fit.viewer_gone()
        if handoff.ending.done():
            with contextlib.suppress(ConnectionError, RuntimeError):
                await socket.send_text(
                    {"type": "ended", "outcome": handoff.ending.result().value}
                )
        elif replaced.is_set() and not viewer.resumed:
            with contextlib.suppress(ConnectionError, RuntimeError):
                await socket.send_text({"type": "replaced"})
            await socket.close(_CLOSE_REPLACED)
            return
        await socket.close()

    async def _reply(
        self,
        writer: asyncio.StreamWriter,
        status: int,
        body: bytes | None = None,
        content_type: str = "text/plain; charset=utf-8",
    ) -> None:
        payload = _REASONS[status].encode("ascii") if body is None else body
        csp = (
            "default-src 'none'; script-src 'self'; style-src 'self'; "
            f"connect-src 'self' ws://{self._authority}; base-uri 'none'; "
            "form-action 'none'; frame-ancestors 'none'"
        )
        headers = (
            f"HTTP/1.1 {status} {_REASONS[status]}\r\n"
            f"Content-Type: {content_type}\r\n"
            f"Content-Length: {len(payload)}\r\n"
            "Cache-Control: no-store\r\n"
            "Referrer-Policy: no-referrer\r\n"
            f"Content-Security-Policy: {csp}\r\n"
            "X-Content-Type-Options: nosniff\r\n"
            "X-Frame-Options: DENY\r\n"
            "Cross-Origin-Opener-Policy: same-origin\r\n"
            "Cross-Origin-Resource-Policy: same-origin\r\n"
            "Connection: close\r\n\r\n"
        )
        writer.write(headers.encode("ascii") + payload)
        await writer.drain()
