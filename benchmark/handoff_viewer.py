from __future__ import annotations

import base64
import json
import os
import socket
import struct
import threading
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import Final, Self
from urllib.parse import urlsplit

VIEWER_TIMEOUT: Final = 10.0
PERSON_ACTIVE_SECONDS: Final = 5.0
REPLY_SECONDS: Final = PERSON_ACTIVE_SECONDS + 1.0
FRAME_HEADER: Final = struct.Struct(">II")


@dataclass(frozen=True)
class HttpReply:
    status: int
    headers: dict[str, str]
    body: bytes


@dataclass(frozen=True)
class StreamedFrame:
    width: int
    height: int
    jpeg: bytes


def authority_of(url: str) -> str:
    return urlsplit(url).netloc


def _connect(url: str) -> socket.socket:
    parts = urlsplit(url)
    assert parts.hostname is not None and parts.port is not None
    return socket.create_connection((parts.hostname, parts.port), VIEWER_TIMEOUT)


def _read_head(connection: socket.socket) -> tuple[int, dict[str, str], bytes]:
    received = b""
    while b"\r\n\r\n" not in received:
        chunk = connection.recv(4096)
        if not chunk:
            break
        received += chunk
    if b"\r\n" not in received:
        raise ConnectionError(
            f"server closed the connection after {len(received)} bytes, "
            "before a complete status line"
        )
    head, _, rest = received.partition(b"\r\n\r\n")
    lines = head.decode("ascii").split("\r\n")
    status = int(lines[0].split(" ")[1])
    headers = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        headers[name.strip().lower()] = value.strip()
    return status, headers, rest


def http_request(
    url: str,
    *,
    method: str = "GET",
    host: str | None = None,
    headers: Mapping[str, str] | None = None,
    target: str | None = None,
) -> HttpReply:
    parts = urlsplit(url)
    lines = [
        f"{method} {target or parts.path} HTTP/1.1",
        f"Host: {host or parts.netloc}",
        *(f"{name}: {value}" for name, value in (headers or {}).items()),
        "Connection: close",
    ]
    with _connect(url) as connection:
        connection.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("ascii"))
        status, reply_headers, body = _read_head(connection)
        while chunk := connection.recv(65536):
            body += chunk
    return HttpReply(status, reply_headers, body)


class ScriptedViewer:
    def __init__(self, connection: socket.socket, leftover: bytes) -> None:
        self._connection = connection
        self._buffer = leftover
        self._ended = False
        self.close_code: int | None = None

    @classmethod
    def connect(
        cls,
        page_url: str,
        *,
        origin: str | None = "same",
        host: str | None = None,
        viewer: str | None = None,
    ) -> Self | int:
        parts = urlsplit(page_url)
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        query = "" if viewer is None else f"?viewer={viewer}"
        lines = [
            f"GET {parts.path}ws{query} HTTP/1.1",
            f"Host: {host or parts.netloc}",
            "Upgrade: websocket",
            "Connection: keep-alive, Upgrade",
            f"Sec-WebSocket-Key: {key}",
            "Sec-WebSocket-Version: 13",
        ]
        if origin == "same":
            lines.append(f"Origin: http://{parts.netloc}")
        elif origin is not None:
            lines.append(f"Origin: {origin}")
        connection = _connect(page_url)
        try:
            connection.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("ascii"))
            status, _, rest = _read_head(connection)
        except OSError:
            connection.close()
            raise
        if status != 101:
            connection.close()
            return status
        return cls(connection, rest)

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *args: object) -> None:
        self.close()

    def _read(self, count: int) -> bytes:
        while len(self._buffer) < count:
            chunk = self._connection.recv(65536)
            if not chunk:
                raise ConnectionError("viewer connection closed")
            self._buffer += chunk
        data, self._buffer = self._buffer[:count], self._buffer[count:]
        return data

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        mask = os.urandom(4)
        length = len(payload)
        if length < 126:
            header = struct.pack(">BB", 0x80 | opcode, 0x80 | length)
        else:
            header = struct.pack(">BBH", 0x80 | opcode, 0x80 | 126, length)
        masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
        self._connection.sendall(header + mask + masked)

    def send(self, message: Mapping[str, object]) -> None:
        self._send_frame(0x1, json.dumps(message).encode("utf-8"))

    def receive(self) -> dict[str, object] | StreamedFrame | None:
        first, second = self._read(2)
        length = second & 0x7F
        if length == 126:
            (length,) = struct.unpack(">H", self._read(2))
        elif length == 127:
            (length,) = struct.unpack(">Q", self._read(8))
        payload = self._read(length)
        opcode = first & 0x0F
        if opcode == 0x8:
            if len(payload) >= 2:
                (self.close_code,) = struct.unpack(">H", payload[:2])
            return None
        if opcode == 0x2:
            width, height = FRAME_HEADER.unpack(payload[: FRAME_HEADER.size])
            return StreamedFrame(width, height, payload[FRAME_HEADER.size :])
        message = json.loads(payload)
        assert isinstance(message, dict)
        return message

    def receive_frame(self) -> StreamedFrame:
        while True:
            received = self.receive()
            if isinstance(received, StreamedFrame):
                return received
            if received is None:
                raise ConnectionError("viewer closed before a frame arrived")

    def receive_message(
        self, kind: str, timeout: float | None = None
    ) -> dict[str, object]:
        deadline = None if timeout is None else time.monotonic() + timeout
        while True:
            if deadline is not None and time.monotonic() > deadline:
                raise TimeoutError(f"{kind!r} did not arrive in {timeout} seconds")
            received = self.receive()
            if received is None:
                raise ConnectionError(f"viewer closed before {kind!r} arrived")
            if isinstance(received, dict) and received.get("type") == kind:
                return received

    def end(self) -> None:
        if self._ended:
            return
        self._ended = True
        try:
            self._send_frame(0x8, struct.pack(">H", 1000))
        except OSError:
            pass

    def close(self) -> None:
        self.end()
        try:
            self._connection.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self._connection.close()


def wait_until(condition: Callable[[], bool], timeout: float = VIEWER_TIMEOUT) -> None:
    deadline = time.monotonic() + timeout
    while not condition():
        if time.monotonic() > deadline:
            raise AssertionError("condition was not met in time")
        time.sleep(0.01)


class ViewerReader:
    def __init__(self, viewer: ScriptedViewer) -> None:
        self.viewer = viewer
        self.frames: list[float] = []
        self._changed = threading.Condition()
        self._stopped = False
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _read(self) -> None:
        try:
            while True:
                received = self.viewer.receive()
                if received is None:
                    return
                if isinstance(received, StreamedFrame):
                    with self._changed:
                        self.frames.append(time.monotonic())
                        self._changed.notify_all()
        except (ConnectionError, OSError):
            return
        finally:
            with self._changed:
                self._stopped = True
                self._changed.notify_all()

    def wait_frame(self, timeout: float) -> float | None:
        with self._changed:
            self._changed.wait_for(lambda: self.frames or self._stopped, timeout)
            return self.frames[0] if self.frames else None
