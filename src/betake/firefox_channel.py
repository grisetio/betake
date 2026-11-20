from __future__ import annotations

import asyncio
import contextlib
import itertools
import json
import os
import shutil
import socket
import struct
import sys
import tempfile
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from enum import IntEnum
from pathlib import Path
from typing import Final

from .deadlines import DeadlineExpired
from .diagnostics import DiagnosticStage, SanitizedCause
from .driver import (
    DriverFailureError,
    NavigationFailureReason,
    UnsupportedCodecError,
    invalid_target,
    navigation_failure,
)
from .launch_failures import LaunchCheckError, LaunchFailureCause
from .observation import BROWSER_PAGE_DETAIL
from .protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_PAGE,
    NOT_FOUND,
    STALE_REF,
    UNSUPPORTED_OPERATION,
    ProtocolError,
)
from .shown_documents import ViewerShown

PROTOCOL_NAME: Final = "betake-firefox"
SUPPORTED_VERSIONS: Final = (1,)
CHANNEL_ENV: Final = "BETAKE_FIREFOX_CHANNEL"
CHANNEL_NAME: Final = "channel"
FRAME_HEADER: Final = struct.Struct("!IB")
BINARY_HEADER: Final = struct.Struct("!I")
MAX_FRAME_BYTES: Final = 64 * 1024 * 1024
STALE_DETAIL: Final = "element is detached"
MOVED_DETAIL: Final = "the element moved before the input started; run look again"
COVERED_DETAIL: Final = "the input point is covered by another element: {by}"
PAGE_CHANGED_DETAIL: Final = (
    "the page changed during the keys, so the rest were not sent; run look again"
)
FOCUS_CHANGED_DETAIL: Final = (
    "focus left the page or frame during the keys, so the rest were not sent"
)
FOCUS_MOVED_DETAIL: Final = (
    "focus moved off the field before the keys, so none were sent; run look again"
)
DROPDOWN_CLOSED_DETAIL: Final = (
    "the select's dropdown closed before the option was chosen"
)
SOL_LOCAL: Final = 0
LOCAL_PEERPID: Final = 0x002
UNIX_PATH_LIMIT: Final = 104


class FrameKind(IntEnum):
    MESSAGE = 1
    BINARY = 2


class ChannelProtocolError(Exception):
    pass


class ChannelClosedError(Exception):
    pass


@dataclass(frozen=True)
class MessageFrame:
    message: Mapping[str, object]


@dataclass(frozen=True)
class BinaryFrame:
    header: Mapping[str, object]
    payload: bytes = field(repr=False)


Frame = MessageFrame | BinaryFrame


def _json_object(data: bytes) -> Mapping[str, object]:
    try:
        value = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as error:
        raise ChannelProtocolError("a frame is not a JSON object") from error
    if not isinstance(value, dict):
        raise ChannelProtocolError("a frame is not a JSON object")
    return value


def _encode_json(value: Mapping[str, object]) -> bytes:
    return json.dumps(value, separators=(",", ":"), allow_nan=False).encode("utf-8")


def _frame(kind: FrameKind, body: bytes) -> bytes:
    if len(body) > MAX_FRAME_BYTES:
        raise ChannelProtocolError("a frame is too large")
    return FRAME_HEADER.pack(len(body), kind) + body


def encode_message(message: Mapping[str, object]) -> bytes:
    return _frame(FrameKind.MESSAGE, _encode_json(message))


def encode_binary(header: Mapping[str, object], payload: bytes) -> bytes:
    head = _encode_json(header)
    return _frame(FrameKind.BINARY, BINARY_HEADER.pack(len(head)) + head + payload)


def decode_body(kind: int, body: bytes) -> Frame:
    if kind == FrameKind.MESSAGE:
        return MessageFrame(_json_object(body))
    if kind == FrameKind.BINARY:
        if len(body) < BINARY_HEADER.size:
            raise ChannelProtocolError("a binary frame has no header")
        (head_length,) = BINARY_HEADER.unpack_from(body)
        head_end = BINARY_HEADER.size + head_length
        if head_end > len(body):
            raise ChannelProtocolError("a binary frame header overruns its frame")
        return BinaryFrame(
            _json_object(body[BINARY_HEADER.size : head_end]), body[head_end:]
        )
    raise ChannelProtocolError("a frame has an unknown kind")


class FrameDecoder:
    def __init__(self) -> None:
        self._buffer = bytearray()

    def feed(self, data: bytes) -> list[Frame]:
        self._buffer.extend(data)
        frames: list[Frame] = []
        while len(self._buffer) >= FRAME_HEADER.size:
            length, kind = FRAME_HEADER.unpack_from(self._buffer)
            if length > MAX_FRAME_BYTES:
                raise ChannelProtocolError("a frame is too large")
            end = FRAME_HEADER.size + length
            if len(self._buffer) < end:
                break
            body = bytes(self._buffer[FRAME_HEADER.size : end])
            del self._buffer[:end]
            frames.append(decode_body(kind, body))
        return frames


async def read_frame(reader: asyncio.StreamReader) -> Frame:
    try:
        header = await reader.readexactly(FRAME_HEADER.size)
    except asyncio.IncompleteReadError as error:
        raise ChannelClosedError("the browser closed its channel") from error
    length, kind = FRAME_HEADER.unpack(header)
    if length > MAX_FRAME_BYTES:
        raise ChannelProtocolError("a frame is too large")
    try:
        body = await reader.readexactly(length)
    except asyncio.IncompleteReadError as error:
        raise ChannelClosedError("the browser closed its channel") from error
    return decode_body(kind, body)


def negotiate_version(hello: Mapping[str, object]) -> int:
    offered = hello.get("versions")
    if (
        hello.get("type") != "hello"
        or hello.get("protocol") != PROTOCOL_NAME
        or not isinstance(offered, list)
    ):
        raise LaunchCheckError(
            LaunchFailureCause.CHANNEL_REFUSED, "the browser sent no valid hello"
        )
    common = {
        version
        for version in offered
        if isinstance(version, int) and not isinstance(version, bool)
    } & set(SUPPORTED_VERSIONS)
    if not common:
        raise LaunchCheckError(
            LaunchFailureCause.DRIVER_PROTOCOL_INCOMPATIBLE,
            "the browser's driver speaks no protocol version this broker supports",
        )
    return max(common)


def peer_pid(connection: socket.socket) -> int | None:
    if sys.platform == "darwin":
        return connection.getsockopt(SOL_LOCAL, LOCAL_PEERPID)
    if sys.platform.startswith("linux"):
        credentials = connection.getsockopt(
            socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i")
        )
        return struct.unpack("3i", credentials)[0]
    return None


def _channel_refused(detail: str) -> LaunchCheckError:
    return LaunchCheckError(LaunchFailureCause.CHANNEL_REFUSED, detail)


class ChannelListener:
    def __init__(self, directory: Path, listener: socket.socket) -> None:
        self.directory = directory
        self.path = directory / CHANNEL_NAME
        self._listener: socket.socket | None = listener

    @classmethod
    def open(cls, parent: Path | None = None) -> ChannelListener:
        directory = Path(tempfile.mkdtemp(prefix="betake-", dir=parent))
        try:
            directory.chmod(0o700)
            path = directory / CHANNEL_NAME
            if len(os.fsencode(path)) >= UNIX_PATH_LIMIT:
                raise OSError("the channel path is too long for a Unix socket")
            listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                listener.bind(os.fspath(path))
                path.chmod(0o600)
                listener.listen(1)
                listener.setblocking(False)
            except BaseException:
                listener.close()
                raise
        except BaseException:
            shutil.rmtree(directory, ignore_errors=True)
            raise
        return cls(directory, listener)

    @property
    def listening(self) -> bool:
        return self._listener is not None

    async def accept(self, expected_pid: int) -> socket.socket:
        listener = self._listener
        if listener is None:
            raise _channel_refused("the channel accepts one connection")
        try:
            connection, _address = await asyncio.get_running_loop().sock_accept(
                listener
            )
        finally:
            self._stop_listening()
        try:
            pid = peer_pid(connection)
        except OSError as error:
            connection.close()
            raise _channel_refused(
                "the channel peer could not be identified"
            ) from error
        if pid != expected_pid:
            connection.close()
            raise _channel_refused(
                "a process other than the browser reached the channel"
            )
        return connection

    def _stop_listening(self) -> None:
        listener, self._listener = self._listener, None
        if listener is not None:
            listener.close()

    def close(self) -> None:
        self._stop_listening()
        shutil.rmtree(self.directory, ignore_errors=True)


EventHandler = Callable[[Mapping[str, object]], None]
BinaryHandler = Callable[[BinaryFrame], None]


class FirefoxChannel:
    def __init__(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        version: int,
    ) -> None:
        self.version = version
        self._reader = reader
        self._writer = writer
        self._ids = itertools.count(1)
        self._pending: dict[int, asyncio.Future[object]] = {}
        self._event_handler: EventHandler | None = None
        self._binary_handler: BinaryHandler | None = None
        self._close_handler: Callable[[], None] | None = None
        self.closed = asyncio.Event()
        self._reading = asyncio.create_task(self._read_loop())

    @classmethod
    async def handshake(cls, connection: socket.socket) -> FirefoxChannel:
        reader, writer = await asyncio.open_connection(sock=connection)
        try:
            frame = await read_frame(reader)
            if not isinstance(frame, MessageFrame):
                raise _channel_refused("the browser sent no valid hello")
            try:
                version = negotiate_version(frame.message)
            except LaunchCheckError:
                writer.write(
                    encode_message(
                        {"type": "refused", "versions": list(SUPPORTED_VERSIONS)}
                    )
                )
                await writer.drain()
                raise
            writer.write(encode_message({"type": "welcome", "version": version}))
            await writer.drain()
        except (ChannelClosedError, ChannelProtocolError, OSError) as error:
            writer.close()
            raise _channel_refused("the browser's hello was malformed") from error
        except BaseException:
            writer.close()
            raise
        return cls(reader, writer, version)

    def set_event_handler(self, handler: EventHandler | None) -> None:
        self._event_handler = handler

    def set_binary_handler(self, handler: BinaryHandler | None) -> None:
        self._binary_handler = handler

    def set_close_handler(self, handler: Callable[[], None] | None) -> None:
        self._close_handler = handler

    @property
    def is_open(self) -> bool:
        return not self.closed.is_set()

    async def call(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        *,
        timeout: float,
    ) -> object:
        if self.closed.is_set():
            raise channel_lost()
        request_id = next(self._ids)
        future: asyncio.Future[object] = asyncio.get_running_loop().create_future()
        self._pending[request_id] = future
        try:
            self._writer.write(
                encode_message(
                    {
                        "type": "request",
                        "id": request_id,
                        "method": method,
                        "params": dict(params or {}),
                    }
                )
            )
            await self._writer.drain()
            return await asyncio.wait_for(asyncio.shield(future), timeout)
        except TimeoutError as error:
            raise DeadlineExpired from error
        except (ConnectionError, OSError) as error:
            raise channel_lost() from error
        finally:
            self._pending.pop(request_id, None)

    async def _read_loop(self) -> None:
        try:
            while True:
                frame = await read_frame(self._reader)
                if isinstance(frame, BinaryFrame):
                    if self._binary_handler is not None:
                        self._binary_handler(frame)
                    continue
                self._dispatch(frame.message)
        except (ChannelClosedError, ChannelProtocolError, ConnectionError, OSError):
            pass
        finally:
            self._finish()

    def _dispatch(self, message: Mapping[str, object]) -> None:
        kind = message.get("type")
        if kind == "response":
            request_id = message.get("id")
            future = (
                self._pending.get(request_id) if isinstance(request_id, int) else None
            )
            if future is None or future.done():
                return
            if "error" in message:
                future.set_exception(driver_error(message["error"]))
            else:
                future.set_result(message.get("result"))
        elif kind == "event" and self._event_handler is not None:
            self._event_handler(message)

    def _finish(self) -> None:
        first = not self.closed.is_set()
        self.closed.set()
        for future in self._pending.values():
            if not future.done():
                future.set_exception(channel_lost())
        self._pending.clear()
        self._writer.close()
        if first and self._close_handler is not None:
            self._close_handler()

    async def close(self) -> None:
        self._writer.close()
        self._reading.cancel()
        with contextlib.suppress(asyncio.CancelledError, Exception):
            await self._reading
        self._finish()


def channel_lost() -> DriverFailureError:
    return DriverFailureError(
        DiagnosticStage.TRANSPORT,
        SanitizedCause.ENGINE_TRANSPORT_FAILURE,
        "the browser channel closed",
    )


NAVIGATION_STATUS_REASONS: Final[Mapping[str, NavigationFailureReason]] = {
    "NS_ERROR_UNKNOWN_HOST": NavigationFailureReason.NAME_NOT_RESOLVED,
    "NS_ERROR_UNKNOWN_PROXY_HOST": NavigationFailureReason.NAME_NOT_RESOLVED,
    "NS_ERROR_CONNECTION_REFUSED": NavigationFailureReason.CONNECTION_REFUSED,
    "NS_ERROR_PROXY_CONNECTION_REFUSED": NavigationFailureReason.CONNECTION_FAILED,
    "NS_ERROR_NET_RESET": NavigationFailureReason.CONNECTION_RESET,
    "NS_ERROR_NET_INTERRUPT": NavigationFailureReason.CONNECTION_RESET,
    "NS_ERROR_NET_PARTIAL_TRANSFER": NavigationFailureReason.CONNECTION_RESET,
    "NS_ERROR_NET_TIMEOUT": NavigationFailureReason.CONNECTION_TIMED_OUT,
    "NS_ERROR_NET_TIMEOUT_EXTERNAL": NavigationFailureReason.CONNECTION_TIMED_OUT,
    "NS_ERROR_REDIRECT_LOOP": NavigationFailureReason.REDIRECT_LOOP,
    "NS_BINDING_ABORTED": NavigationFailureReason.ABORTED,
    "NS_BINDING_RETARGETED": NavigationFailureReason.DOWNLOAD_STARTED,
    "NS_ERROR_OFFLINE": NavigationFailureReason.CONNECTION_FAILED,
}
NAVIGATION_STATUS_PREFIXES: Final[tuple[tuple[str, NavigationFailureReason], ...]] = (
    ("SSL_ERROR_", NavigationFailureReason.TLS_FAILED),
    ("SEC_ERROR_", NavigationFailureReason.TLS_FAILED),
    ("MOZILLA_PKIX_ERROR_", NavigationFailureReason.TLS_FAILED),
    ("NS_ERROR_SSL", NavigationFailureReason.TLS_FAILED),
    ("NS_ERROR_BLOCKED", NavigationFailureReason.BLOCKED),
    ("NS_ERROR_CSP", NavigationFailureReason.BLOCKED),
    ("NS_ERROR_MALWARE", NavigationFailureReason.BLOCKED),
    ("NS_ERROR_PHISHING", NavigationFailureReason.BLOCKED),
    ("NS_ERROR_UNWANTED", NavigationFailureReason.BLOCKED),
    ("NS_ERROR_HARMFUL", NavigationFailureReason.BLOCKED),
    ("NS_ERROR_TRACKING", NavigationFailureReason.BLOCKED),
    ("0x805a", NavigationFailureReason.TLS_FAILED),
    ("NS_ERROR_NET_", NavigationFailureReason.CONNECTION_FAILED),
    ("NS_ERROR_PROXY_", NavigationFailureReason.CONNECTION_FAILED),
)


def navigation_reason(status: object) -> NavigationFailureReason:
    if not isinstance(status, str):
        return NavigationFailureReason.FAILED
    reason = NAVIGATION_STATUS_REASONS.get(status)
    if reason is not None:
        return reason
    for prefix, prefixed in NAVIGATION_STATUS_PREFIXES:
        if status.startswith(prefix):
            return prefixed
    return NavigationFailureReason.FAILED


def browser_page() -> ProtocolError:
    return ProtocolError(BROWSER_PAGE, BROWSER_PAGE_DETAIL)


def driver_error(payload: object) -> Exception:
    error_class = payload.get("class") if isinstance(payload, dict) else None
    if error_class == "navigation_failed":
        assert isinstance(payload, dict)
        return navigation_failure(navigation_reason(payload.get("status")))
    if error_class == "invalid_url":
        return invalid_target("the browser cannot load this URL")
    if error_class == "no_tab":
        return ProtocolError(NOT_FOUND, "tab was not found")
    if error_class == "timeout":
        return DeadlineExpired()
    if error_class == "stale":
        return ProtocolError(STALE_REF, STALE_DETAIL)
    if error_class == "target_moved":
        return ProtocolError(STALE_REF, MOVED_DETAIL)
    if error_class == "focus_changed":
        assert isinstance(payload, dict)
        if payload.get("document"):
            return ProtocolError(STALE_REF, PAGE_CHANGED_DETAIL)
        return invalid_target(FOCUS_CHANGED_DETAIL)
    if error_class == "focus_moved":
        return invalid_target(FOCUS_MOVED_DETAIL)
    if error_class == "dropdown_closed":
        return invalid_target(DROPDOWN_CLOSED_DETAIL)
    if error_class == "target_covered":
        assert isinstance(payload, dict)
        return invalid_target(COVERED_DETAIL.format(by=payload.get("by")))
    if error_class == "content_unavailable":
        return browser_page()
    if error_class == "viewer":
        return ViewerShown()
    if error_class == "unsupported_codec":
        return UnsupportedCodecError()
    if error_class == "unsupported":
        return ProtocolError(
            UNSUPPORTED_OPERATION, "the browser's driver does not support this request"
        )
    return DriverFailureError(
        DiagnosticStage.TRANSPORT,
        SanitizedCause.ENGINE_PAGE_FAILURE,
        "the browser failed the request",
        BROWSER_CRASHED,
    )
