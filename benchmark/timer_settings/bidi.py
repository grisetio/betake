from __future__ import annotations

import base64
import hashlib
import json
import os
import socket
import struct
import time
from collections.abc import Callable, Sequence
from typing import Any, Protocol

WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
TEXT, CLOSE, PING, PONG = 1, 8, 9, 10


class PlanStep(Protocol):
    @property
    def kind(self) -> str: ...
    @property
    def x(self) -> float: ...
    @property
    def y(self) -> float: ...
    @property
    def delay_ms(self) -> float: ...


def accept_key(key: str) -> str:
    digest = hashlib.sha1((key + WEBSOCKET_GUID).encode()).digest()
    return base64.b64encode(digest).decode()


def encode_client_frame(
    payload: bytes, opcode: int = TEXT, mask: bytes | None = None
) -> bytes:
    mask = mask if mask is not None else os.urandom(4)
    length = len(payload)
    if length < 126:
        header = struct.pack("!BB", 0x80 | opcode, 0x80 | length)
    elif length < 1 << 16:
        header = struct.pack("!BBH", 0x80 | opcode, 0x80 | 126, length)
    else:
        header = struct.pack("!BBQ", 0x80 | opcode, 0x80 | 127, length)
    masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
    return header + mask + masked


def decode_frame(read: Callable[[int], bytes]) -> tuple[bool, int, bytes]:
    first, second = read(2)
    length = second & 0x7F
    if length == 126:
        (length,) = struct.unpack("!H", read(2))
    elif length == 127:
        (length,) = struct.unpack("!Q", read(8))
    mask = read(4) if second & 0x80 else b""
    payload = read(length) if length else b""
    if mask:
        payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
    return bool(first & 0x80), first & 0x0F, payload


class WebSocket:
    def __init__(self, host: str, port: int, path: str, timeout: float = 30.0) -> None:
        self._sock = socket.create_connection((host, port), timeout=timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self._sock.sendall(request.encode())
        head = b""
        while b"\r\n\r\n" not in head:
            chunk = self._sock.recv(1)
            if not chunk:
                raise ConnectionError("websocket handshake closed")
            head += chunk
        status, *lines = head.decode("latin-1").split("\r\n")
        if " 101 " not in status:
            raise ConnectionError(status)
        headers = {
            name.strip().lower(): value.strip()
            for name, _, value in (line.partition(":") for line in lines if line)
        }
        if headers.get("sec-websocket-accept") != accept_key(key):
            raise ConnectionError("bad websocket accept key")

    def _read(self, count: int) -> bytes:
        data = b""
        while len(data) < count:
            chunk = self._sock.recv(count - len(data))
            if not chunk:
                raise ConnectionError("websocket closed")
            data += chunk
        return data

    def send_text(self, text: str) -> None:
        self._sock.sendall(encode_client_frame(text.encode()))

    def recv_text(self, timeout: float) -> str:
        self._sock.settimeout(timeout)
        parts: list[bytes] = []
        while True:
            fin, opcode, payload = decode_frame(self._read)
            if opcode == PING:
                self._sock.sendall(encode_client_frame(payload, PONG))
                continue
            if opcode == CLOSE:
                raise ConnectionError("websocket closed by peer")
            if opcode in (TEXT, 0):
                parts.append(payload)
                if fin:
                    return b"".join(parts).decode()

    def close(self) -> None:
        try:
            self._sock.sendall(encode_client_frame(b"", CLOSE))
        except OSError:
            pass
        self._sock.close()


class BiDi:
    def __init__(self, port: int, connect_timeout: float = 90.0) -> None:
        deadline = time.monotonic() + connect_timeout
        while True:
            try:
                self._ws = WebSocket("127.0.0.1", port, "/session")
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.2)
        self._next = 0

    def command(
        self, method: str, params: dict[str, Any] | None = None, timeout: float = 60.0
    ) -> Any:
        self._next += 1
        ident = self._next
        self._ws.send_text(
            json.dumps({"id": ident, "method": method, "params": params or {}})
        )
        deadline = time.monotonic() + timeout
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError(method)
            message = json.loads(self._ws.recv_text(left))
            if message.get("id") != ident:
                continue
            if message.get("type") == "error":
                raise RuntimeError(
                    f"{method}: {message.get('error')}: {message.get('message')}"
                )
            return message.get("result")

    def close(self) -> None:
        self._ws.close()


NATIVE_MESSAGES = {"move": 3, "down": 1, "up": 2}

NATIVE_MOUSE_SCRIPT = """(async () => {
  const steps = %s;
  const { setTimeout } = ChromeUtils.importESModule("resource://gre/modules/Timer.sys.mjs");
  const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
  const rect = window.gBrowser.selectedBrowser.getBoundingClientRect();
  const scale = window.devicePixelRatio;
  const left = window.mozInnerScreenX + rect.left;
  const top = window.mozInnerScreenY + rect.top;
  for (const step of steps) {
    window.windowUtils.sendNativeMouseEvent(
      Math.round((left + step.x) * scale), Math.round((top + step.y) * scale),
      step.message, 0, 0, null, null);
    if (step.delayMs) await delay(step.delayMs);
  }
  return { scale, left, top };
})()"""


def native_steps(steps: Sequence[PlanStep]) -> list[dict[str, float | int]]:
    return [
        {
            "message": NATIVE_MESSAGES[step.kind],
            "x": step.x,
            "y": step.y,
            "delayMs": step.delay_ms,
        }
        for step in steps
    ]


def native_mouse_script(steps: Sequence[PlanStep]) -> str:
    return NATIVE_MOUSE_SCRIPT % json.dumps(native_steps(steps))
