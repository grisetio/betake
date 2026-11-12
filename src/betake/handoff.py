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
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from importlib import resources
from typing import Final, NamedTuple, Protocol, cast

from .driver import (
    DriverFrame,
    DriverPoint,
    ForwardedInput,
    KeyPress,
    PathPoint,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    SemanticDriver,
    TextEntry,
    WheelTurn,
)
from .registry import POINTER_COORDINATE_LIMIT
from .view_passkeys import (
    LINK_SECONDS,
    LOCAL_RP_ID,
    NO_DEVICE_REGISTERED,
    AssertionRefused,
    LocalGate,
    PasskeyError,
)
from .webauthn import WebAuthnError

LOOPBACK_HOST: Final = "127.0.0.1"
TOKEN_BYTES: Final = 32
HANDOFF_PATH: Final = re.compile(
    r"/h/(?P<token>[A-Za-z0-9_-]{1,128})/(?P<resource>|viewer\.js|viewer\.css|ws)"
)
LOCAL_VIEW_PATH: Final = re.compile(
    r"/h/(?P<name>[A-Za-z0-9_-]{1,128})/"
    r"(?P<resource>|viewer\.js|viewer\.css|ws|passkey\.js|passkey\.css"
    r"|options|assert|release)"
)
REGISTER_PATH: Final = re.compile(
    r"/register/(?P<token>[A-Za-z0-9_-]{1,128})(?:/(?P<action>options|credential|state))?"
)
REGISTER_ASSET: Final = re.compile(r"/register/(?P<asset>passkey\.js|passkey\.css)")
CLAIM_COOKIE: Final = "view"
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
MAX_CLICKS: Final = 3
MAX_PATH_POINTS: Final = 128
MAX_PATH_SPAN_MS: Final = 1000 / 30
FAST_POINTER_GAP_MS: Final = 1000 / 1000
_TIMESTAMP_LIMIT_MS: Final = 1e12
PENDING_INPUTS: Final = 256
_REQUEST_HEAD_BYTES: Final = 8_192
_REQUEST_HEAD_SECONDS: Final = 10.0
_MESSAGE_BYTES: Final = 16_384
_BODY_BYTES: Final = 65_536
_VIEWER_CLOSE_SECONDS: Final = 2.0
_WEBSOCKET_GUID: Final = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
_FRAME_HEADER: Final = struct.Struct(">II")
_CLOSE_NORMAL: Final = 1000
_CLOSE_PROTOCOL: Final = 1002
_CLOSE_UNSUPPORTED: Final = 1003
_CLOSE_TOO_BIG: Final = 1009
_VIEWER_ASSETS: Final[dict[str, tuple[str, str]]] = {
    "": ("handoff_viewer.html", "text/html; charset=utf-8"),
    "viewer.js": ("handoff_viewer.js", "text/javascript; charset=utf-8"),
    "viewer.css": ("handoff_viewer.css", "text/css; charset=utf-8"),
}
_PASSKEY_ASSETS: Final[dict[str, tuple[str, str]]] = {
    "passkey.js": ("passkey.js", "text/javascript; charset=utf-8"),
    "passkey.css": ("passkey.css", "text/css; charset=utf-8"),
}
_ASSERT_PAGE: Final = ("passkey_assert.html", "text/html; charset=utf-8")
_REGISTER_PAGE: Final = ("passkey_register.html", "text/html; charset=utf-8")
_BROWSERS: Final = (
    ("Edg/", "Edge"),
    ("Firefox/", "Firefox"),
    ("Chrome/", "Chrome"),
    ("Safari/", "Safari"),
)
_REASONS: Final[dict[int, str]] = {
    101: "Switching Protocols",
    200: "OK",
    400: "Bad Request",
    403: "Forbidden",
    404: "Not Found",
    405: "Method Not Allowed",
    409: "Conflict",
    411: "Length Required",
    413: "Content Too Large",
    415: "Unsupported Media Type",
    421: "Misdirected Request",
    429: "Too Many Requests",
}


class HandoffOutcome(StrEnum):
    DONE = "done"
    CANCELLED = "cancelled"
    TIMED_OUT = "timed_out"
    CLOSED = "closed"


def _new_token() -> str:
    return secrets.token_urlsafe(TOKEN_BYTES)


def _new_ending() -> asyncio.Future[HandoffOutcome]:
    return asyncio.get_running_loop().create_future()


@dataclass(eq=False)
class Handoff:
    tab_id: str
    site: str
    reason: str
    token: str = field(default_factory=_new_token, repr=False)
    name: str = field(default_factory=_new_token, repr=False)
    view_fallback: str | None = None
    ending: asyncio.Future[HandoffOutcome] = field(
        default_factory=_new_ending, repr=False
    )

    def finish(self, outcome: HandoffOutcome) -> None:
        if not self.ending.done():
            self.ending.set_result(outcome)


class HandoffView(Protocol):
    def viewing(self, handoff: Handoff) -> bool: ...

    def start(self) -> None: ...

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


def joins_run(run: Sequence[ForwardedInput], queued: ForwardedInput) -> bool:
    head = run[0]
    if isinstance(head, (PointerMove, PointerPath)):
        return isinstance(queued, (PointerMove, PointerPath))
    if not isinstance(head, WheelTurn) or not isinstance(queued, WheelTurn):
        return False
    if queued.point != head.point:
        return False
    total = wheel_run([*cast("Sequence[WheelTurn]", run), queued]).delta
    return max(abs(total.x), abs(total.y)) <= POINTER_COORDINATE_LIMIT


def merged_run(run: Sequence[ForwardedInput]) -> ForwardedInput:
    head = run[0]
    if isinstance(head, (PointerMove, PointerPath)):
        return motion_run(cast("Sequence[PointerMove | PointerPath]", run))
    if isinstance(head, WheelTurn):
        return wheel_run(cast("Sequence[WheelTurn]", run))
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


def parse_viewer_message(payload: str) -> ForwardedInput | HandoffOutcome | None:
    try:
        message = json.loads(payload)
    except ValueError:
        return None
    if not isinstance(message, dict):
        return None
    kind = message.get("type")
    if kind == "done":
        return HandoffOutcome.DONE
    if kind == "cancel":
        return HandoffOutcome.CANCELLED
    if kind == "text":
        text = _entered_text(message.get("text"))
        return None if text is None else TextEntry(text)
    if kind == "moves":
        return _path(message)
    if kind in {"keydown", "keyup"}:
        key = forwardable_key(message.get("key"))
        return None if key is None else KeyPress(key, kind == "keydown")
    point = _point(message)
    if point is None:
        return None
    if kind == "move":
        return PointerMove(point)
    if kind == "wheel":
        dx = _finite(message.get("dx"), POINTER_COORDINATE_LIMIT)
        dy = _finite(message.get("dy"), POINTER_COORDINATE_LIMIT)
        if dx is None or dy is None:
            return None
        return WheelTurn(point, DriverPoint(dx, dy))
    if kind in {"down", "up"}:
        try:
            button = PointerButton(message.get("button", PointerButton.LEFT.value))
        except ValueError:
            return None
        clicks = message.get("clicks", 1)
        if (
            isinstance(clicks, bool)
            or not isinstance(clicks, int)
            or not 1 <= clicks <= MAX_CLICKS
        ):
            return None
        return PointerPress(point, button, kind == "down", clicks)
    return None


ViewerEvent = ForwardedInput | HandoffOutcome | None


async def forward_viewer_input(
    driver: SemanticDriver, handoff: Handoff, pending: asyncio.Queue[ViewerEvent]
) -> None:
    held: list[ViewerEvent] = []
    while True:
        event = held.pop() if held else await pending.get()
        if event is None:
            return
        if isinstance(event, HandoffOutcome):
            handoff.finish(event)
            return
        run: list[ForwardedInput] = [event]
        while not pending.empty():
            queued = pending.get_nowait()
            if (
                queued is None
                or isinstance(queued, HandoffOutcome)
                or not joins_run(run, queued)
            ):
                held.append(queued)
                break
            run.append(queued)
        event = merged_run(run)
        with contextlib.suppress(Exception):
            await driver.forward_input(handoff.tab_id, event)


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


class ViewEntry(NamedTuple):
    link: str | None
    unavailable: str | None
    warning: str | None = None


def _browser_name(agent: str | None) -> str:
    for marker, name in _BROWSERS:
        if agent is not None and marker in agent:
            return name
    return "a browser"


def _cookie(headers: dict[str, str], name: str) -> str | None:
    for part in headers.get("cookie", "").split(";"):
        key, separator, value = part.strip().partition("=")
        if separator and key == name:
            return value
    return None


class HandoffServer:
    def __init__(
        self, driver: SemanticDriver, passkeys: LocalGate | None = None
    ) -> None:
        self._driver = driver
        self._passkeys = passkeys
        self._server: asyncio.Server | None = None
        self._port = 0
        self._handoffs: list[Handoff] = []
        self._viewers: dict[Handoff, asyncio.Task[None]] = {}
        self._connections: set[asyncio.Task[None]] = set()
        self._idle_checks: set[asyncio.TimerHandle] = set()
        if passkeys is not None:
            passkeys.on_revoked = self._revoked

    @property
    def serving(self) -> bool:
        return self._server is not None

    def viewing(self, handoff: Handoff) -> bool:
        return handoff in self._viewers

    def start(self) -> None:
        pass

    def status(self) -> dict[str, object]:
        registered = self._passkeys is not None and self._passkeys.has_credentials()
        result: dict[str, object] = {"mode": "local", "registered": registered}
        if not registered:
            result["unavailable"] = NO_DEVICE_REGISTERED
        return result

    async def _ensure_serving(self) -> None:
        if self._server is None:
            self._server = await asyncio.start_server(
                self._accept, LOOPBACK_HOST, 0, limit=_REQUEST_HEAD_BYTES
            )
            self._port = self._server.sockets[0].getsockname()[1]

    async def admit(self, handoff: Handoff) -> str:
        await self._ensure_serving()
        self._handoffs.append(handoff)
        if self._passkeys is not None:
            self._passkeys.open(handoff.name)
        return f"http://{self._authority}/h/{handoff.token}/"

    def entry(self, handoff: Handoff) -> ViewEntry:
        if (
            self._passkeys is None
            or handoff not in self._handoffs
            or not self._passkeys.has_credentials()
        ):
            return ViewEntry(None, NO_DEVICE_REGISTERED)
        return ViewEntry(f"{self._local_origin}/h/{handoff.name}/", None)

    async def open_registration(self, verifier: str) -> tuple[str, float]:
        if self._passkeys is None:
            raise PasskeyError("this broker serves no local view")
        expires = self._passkeys.open_registration(verifier)
        await self._ensure_serving()
        loop = asyncio.get_running_loop()
        check = loop.call_later(LINK_SECONDS + 1, self._idle_check)
        self._idle_checks.add(check)
        return self._local_origin, expires

    def _idle_check(self) -> None:
        if not self._handoffs and not (
            self._passkeys is not None and self._passkeys.registering
        ):
            connection = asyncio.ensure_future(self.close())
            self._connections.add(connection)
            connection.add_done_callback(self._connections.discard)

    def _revoked(self, name: str) -> None:
        for handoff, viewer in tuple(self._viewers.items()):
            if handoff.name == name:
                viewer.cancel()

    async def revoke(self, handoff: Handoff) -> None:
        if handoff in self._handoffs:
            self._handoffs.remove(handoff)
        if self._passkeys is not None:
            self._passkeys.close(handoff.name)
        viewer = self._viewers.get(handoff)
        if viewer is not None:
            done, _ = await asyncio.wait({viewer}, timeout=_VIEWER_CLOSE_SECONDS)
            if not done:
                viewer.cancel()
                await asyncio.gather(viewer, return_exceptions=True)
        if not self._handoffs and not (
            self._passkeys is not None and self._passkeys.registering
        ):
            await self.close()

    async def close(self) -> None:
        for handoff in tuple(self._handoffs):
            handoff.finish(HandoffOutcome.CLOSED)
            if self._passkeys is not None:
                self._passkeys.close(handoff.name)
        self._handoffs.clear()
        for check in self._idle_checks:
            check.cancel()
        self._idle_checks.clear()
        server, self._server = self._server, None
        if server is not None:
            server.close()
        current = asyncio.current_task()
        connections = tuple(
            connection for connection in self._connections if connection is not current
        )
        for connection in connections:
            connection.cancel()
        await asyncio.gather(*connections, return_exceptions=True)
        if server is not None:
            await server.wait_closed()

    @property
    def _authority(self) -> str:
        return f"{LOOPBACK_HOST}:{self._port}"

    @property
    def _local_authority(self) -> str:
        return f"{LOCAL_RP_ID}:{self._port}"

    @property
    def _local_origin(self) -> str:
        return f"http://{self._local_authority}"

    def _handoff_named(self, name: str) -> Handoff | None:
        found: Handoff | None = None
        presented = name.encode("ascii")
        for handoff in self._handoffs:
            if hmac.compare_digest(handoff.name.encode("ascii"), presented):
                found = handoff
        return found

    def _handoff_for(self, token: str) -> Handoff | None:
        found: Handoff | None = None
        presented = token.encode("ascii")
        for handoff in self._handoffs:
            if hmac.compare_digest(handoff.token.encode("ascii"), presented):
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
            with contextlib.suppress(ConnectionError):
                await writer.wait_closed()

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
        host = request.headers.get("host")
        if self._passkeys is not None and host == self._local_authority:
            await self._respond_local(request, reader, writer)
            return
        if host != self._authority:
            await self._reply(writer, 421)
            return
        if request.method != "GET":
            await self._reply(writer, 405)
            return
        match = HANDOFF_PATH.fullmatch(request.target)
        handoff = None if match is None else self._handoff_for(match["token"])
        if match is None or handoff is None:
            await self._reply(writer, 404)
            return
        resource = match["resource"]
        if resource != "ws":
            name, content_type = _VIEWER_ASSETS[resource]
            body = resources.files(__package__).joinpath(name).read_bytes()
            await self._reply(writer, 200, body, content_type)
            return
        await self._upgrade(
            handoff, request, reader, writer, f"http://{self._authority}"
        )

    async def _local_body(
        self,
        request: _Request,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
    ) -> Mapping[str, object] | None:
        if request.method != "POST":
            await self._reply(writer, 405, local=True)
            return None
        if request.headers.get("origin") != self._local_origin:
            await self._reply(writer, 403, local=True)
            return None
        media = request.headers.get("content-type", "").split(";", 1)[0].strip().lower()
        if media != "application/json":
            await self._reply(writer, 415, local=True)
            return None
        length = request.headers.get("content-length")
        if length is None or not length.isdigit():
            await self._reply(writer, 411, local=True)
            return None
        if int(length) > _BODY_BYTES:
            await self._reply(writer, 413, local=True)
            return None
        try:
            raw = await asyncio.wait_for(
                reader.readexactly(int(length)), _REQUEST_HEAD_SECONDS
            )
            body = json.loads(raw) if raw else {}
        except (asyncio.IncompleteReadError, ValueError):
            await self._reply(writer, 400, local=True)
            return None
        if not isinstance(body, dict):
            await self._reply(writer, 400, local=True)
            return None
        return body

    async def _json(
        self,
        writer: asyncio.StreamWriter,
        status: int,
        value: object,
        *,
        cookie: str | None = None,
    ) -> None:
        await self._reply(
            writer,
            status,
            json.dumps(value).encode("utf-8"),
            "application/json",
            local=True,
            cookie=cookie,
        )

    async def _asset(
        self, writer: asyncio.StreamWriter, asset: tuple[str, str]
    ) -> None:
        name, content_type = asset
        body = resources.files(__package__).joinpath(name).read_bytes()
        await self._reply(writer, 200, body, content_type, local=True)

    async def _respond_local(
        self,
        request: _Request,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
    ) -> None:
        gate = self._passkeys
        assert gate is not None
        asset = REGISTER_ASSET.fullmatch(request.target)
        if asset is not None:
            if request.method != "GET":
                await self._reply(writer, 405, local=True)
                return
            await self._asset(writer, _PASSKEY_ASSETS[asset["asset"]])
            return
        registration = REGISTER_PATH.fullmatch(request.target)
        if registration is not None:
            await self._registration(
                gate,
                registration["token"],
                registration["action"],
                request,
                reader,
                writer,
            )
            return
        view = LOCAL_VIEW_PATH.fullmatch(request.target)
        handoff = None if view is None else self._handoff_named(view["name"])
        if view is None or handoff is None:
            await self._reply(writer, 404, local=True)
            return
        await self._local_view(gate, handoff, view["resource"], request, reader, writer)

    async def _registration(
        self,
        gate: LocalGate,
        token: str,
        action: str | None,
        request: _Request,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
    ) -> None:
        if action is None:
            if request.method != "GET":
                await self._reply(writer, 405, local=True)
            elif not gate.registration_usable(token):
                await self._reply(writer, 404, local=True)
            else:
                await self._asset(writer, _REGISTER_PAGE)
            return
        if action == "state":
            if request.method != "GET":
                await self._reply(writer, 405, local=True)
                return
            state = gate.registration_state(token)
            if state is None:
                await self._json(writer, 404, {"error": "this link has expired"})
                return
            await self._json(writer, 200, {"state": state.value})
            return
        body = await self._local_body(request, reader, writer)
        if body is None:
            return
        if action == "options":
            try:
                options = gate.creation_options(token)
            except PasskeyError as error:
                await self._json(writer, 404, {"error": str(error)})
                return
            await self._json(writer, 200, options)
            return
        device = _browser_name(request.headers.get("user-agent"))
        try:
            code = gate.submit_credential(token, body, self._local_origin, device)
        except PasskeyError as error:
            await self._json(writer, 404, {"error": str(error)})
            return
        except WebAuthnError:
            await self._json(writer, 403, {"error": "the passkey was not accepted"})
            return
        await self._json(writer, 200, {"code": code})

    async def _local_view(
        self,
        gate: LocalGate,
        handoff: Handoff,
        resource: str,
        request: _Request,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
    ) -> None:
        cookie = _cookie(request.headers, CLAIM_COOKIE)
        path = f"/h/{handoff.name}/"
        if resource in (
            "",
            "viewer.js",
            "viewer.css",
            "passkey.js",
            "passkey.css",
            "ws",
        ):
            if request.method != "GET":
                await self._reply(writer, 405, local=True)
                return
            held = gate.holds(handoff.name, cookie)
            if resource == "ws":
                if not held:
                    await self._reply(writer, 403, local=True)
                    return
                await self._upgrade(
                    handoff,
                    request,
                    reader,
                    writer,
                    self._local_origin,
                    releasable=True,
                )
            elif resource in _PASSKEY_ASSETS:
                await self._asset(writer, _PASSKEY_ASSETS[resource])
            elif resource == "":
                await self._asset(writer, _VIEWER_ASSETS[""] if held else _ASSERT_PAGE)
            elif held:
                await self._asset(writer, _VIEWER_ASSETS[resource])
            else:
                await self._reply(writer, 404, local=True)
            return
        body = await self._local_body(request, reader, writer)
        if body is None:
            return
        if resource == "options":
            if body.get("purpose") != "view":
                await self._json(writer, 400, {"error": "unknown purpose"})
                return
            try:
                options = gate.assertion_options(handoff.name)
            except PasskeyError as error:
                await self._json(writer, 429, {"error": str(error)})
                return
            await self._json(writer, 200, options)
        elif resource == "assert":
            try:
                issued = gate.assert_view(handoff.name, body, self._local_origin)
            except AssertionRefused:
                await self._json(writer, 403, {"error": "the passkey was not accepted"})
                return
            await self._json(
                writer,
                200,
                {"claimed": True},
                cookie=f"{CLAIM_COOKIE}={issued}; Path={path}; Secure; HttpOnly; SameSite=Strict",
            )
        elif gate.release(handoff.name, cookie):
            await self._json(
                writer,
                200,
                {"released": True},
                cookie=f"{CLAIM_COOKIE}=; Path={path}; Max-Age=0; Secure; HttpOnly; SameSite=Strict",
            )
        else:
            await self._json(
                writer, 403, {"error": "this browser does not hold the view"}
            )

    async def _upgrade(
        self,
        handoff: Handoff,
        request: _Request,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        origin: str,
        *,
        releasable: bool = False,
    ) -> None:
        if request.headers.get("origin") != origin:
            await self._reply(writer, 403)
            return
        accept = _accept_key(request.headers.get("sec-websocket-key", ""))
        if (
            accept is None
            or request.headers.get("upgrade", "").lower() != "websocket"
            or "upgrade" not in _header_tokens(request.headers.get("connection"))
            or request.headers.get("sec-websocket-version") != "13"
        ):
            await self._reply(writer, 400)
            return
        if handoff in self._viewers or handoff.ending.done():
            await self._reply(writer, 409)
            return
        viewer = asyncio.current_task()
        assert viewer is not None
        self._viewers[handoff] = viewer
        try:
            writer.write(
                (
                    "HTTP/1.1 101 Switching Protocols\r\n"
                    "Upgrade: websocket\r\n"
                    "Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
                ).encode("ascii")
            )
            await writer.drain()
            await self._view(
                handoff, _ViewerSocket(reader, writer), releasable=releasable
            )
        finally:
            if self._viewers.get(handoff) is viewer:
                del self._viewers[handoff]

    async def _view(
        self, handoff: Handoff, socket: _ViewerSocket, *, releasable: bool = False
    ) -> None:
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

        async def read_input() -> None:
            with contextlib.suppress(OSError, EOFError):
                while (payload := await socket.receive()) is not None:
                    parsed = parse_viewer_message(payload)
                    if parsed is not None:
                        await pending.put(parsed)
                    if isinstance(parsed, HandoffOutcome):
                        return
            await pending.put(None)

        await socket.send_text(
            {
                "type": "handoff",
                "site": handoff.site,
                "reason": handoff.reason,
                "named_keys": sorted(NAMED_KEYS),
                "path_points": MAX_PATH_POINTS,
                "release": releasable,
            }
        )
        async with self._driver.stream_tab(handoff.tab_id, on_frame):
            sender = asyncio.ensure_future(send_frames())
            reader = asyncio.ensure_future(read_input())
            forwarder = asyncio.ensure_future(
                forward_viewer_input(self._driver, handoff, pending)
            )
            try:
                await asyncio.wait(
                    {sender, forwarder, handoff.ending},
                    return_when=asyncio.FIRST_COMPLETED,
                )
            finally:
                for task in (sender, reader, forwarder):
                    task.cancel()
                await asyncio.gather(sender, reader, forwarder, return_exceptions=True)
        if handoff.ending.done():
            with contextlib.suppress(ConnectionError, RuntimeError):
                await socket.send_text(
                    {"type": "ended", "outcome": handoff.ending.result().value}
                )
        await socket.close()

    async def _reply(
        self,
        writer: asyncio.StreamWriter,
        status: int,
        body: bytes | None = None,
        content_type: str = "text/plain; charset=utf-8",
        *,
        local: bool = False,
        cookie: str | None = None,
    ) -> None:
        payload = _REASONS[status].encode("ascii") if body is None else body
        connect = (
            f"'self' ws://{self._local_authority}"
            if local
            else f"ws://{self._authority}"
        )
        csp = (
            "default-src 'none'; script-src 'self'; style-src 'self'; "
            f"connect-src {connect}; base-uri 'none'; "
            "form-action 'none'; frame-ancestors 'none'"
        )
        headers = (
            f"HTTP/1.1 {status} {_REASONS[status]}\r\n"
            f"Content-Type: {content_type}\r\n"
            f"Content-Length: {len(payload)}\r\n"
            + ("" if cookie is None else f"Set-Cookie: {cookie}\r\n")
            + "Cache-Control: no-store\r\n"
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
