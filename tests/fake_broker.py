from __future__ import annotations

import contextlib
import json
import math
import socket
import struct
import threading
from collections.abc import Mapping, Sequence
from pathlib import Path
from types import TracebackType
from typing import Final, Self, cast

REQUEST_ID: Final = "<request-id>"
SEARCH_PATH: Final = "/usr/bin:/bin"
MAX_FRAME_BYTES: Final[int] = 64 * 1024 * 1024
LENGTH_PREFIX: Final = struct.Struct(">I")
ACCEPT_POLL_SECONDS: Final = 0.05


class FrameError(ValueError):
    pass


def encode(message: Mapping[str, object]) -> bytes:
    payload = json.dumps(message, allow_nan=False, separators=(",", ":")).encode()
    if len(payload) > MAX_FRAME_BYTES:
        raise FrameError(f"payload of {len(payload)} bytes exceeds the frame limit")
    return LENGTH_PREFIX.pack(len(payload)) + payload


def _unique_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    keys = [key for key, _ in pairs]
    duplicates = sorted({key for key in keys if keys.count(key) > 1})
    if duplicates:
        raise FrameError(f"duplicate keys {duplicates}")
    return dict(pairs)


def _finite(text: str) -> float:
    value = float(text)
    if not math.isfinite(value):
        raise FrameError(f"number {text} is not finite")
    return value


def _constant(token: str) -> object:
    raise FrameError(f"non-finite number {token}")


def decode_payload(payload: bytes) -> dict[str, object]:
    try:
        message = json.loads(
            payload.decode("utf-8"),
            object_pairs_hook=_unique_keys,
            parse_float=_finite,
            parse_constant=_constant,
        )
    except UnicodeDecodeError as error:
        raise FrameError(f"payload is not UTF-8: {error}") from error
    except json.JSONDecodeError as error:
        raise FrameError(f"payload is not JSON: {error}") from error
    if not isinstance(message, dict):
        raise FrameError(f"payload is a JSON {type(message).__name__}, not an object")
    return cast("dict[str, object]", message)


class FrameReader:
    def __init__(self, connection: socket.socket) -> None:
        self._connection = connection
        self._buffer = bytearray()

    def _fill(self, size: int) -> bool:
        while len(self._buffer) < size:
            data = self._connection.recv(64 * 1024)
            if not data:
                return False
            self._buffer.extend(data)
        return True

    def read(self) -> bytes | None:
        if not self._fill(LENGTH_PREFIX.size):
            if self._buffer:
                raise FrameError("connection closed inside a length prefix")
            return None
        (length,) = LENGTH_PREFIX.unpack_from(self._buffer)
        if length > MAX_FRAME_BYTES:
            raise FrameError(f"declared length {length} exceeds the frame limit")
        end = LENGTH_PREFIX.size + length
        if not self._fill(end):
            raise FrameError("connection closed inside a frame")
        payload = bytes(self._buffer[LENGTH_PREFIX.size : end])
        del self._buffer[:end]
        return payload


def _request_id(payload: bytes) -> str | None:
    try:
        named = decode_payload(payload).get("request_id")
    except FrameError:
        return None
    return named if isinstance(named, str) else None


def _substituted(value: object, request_id: str) -> object:
    if value == REQUEST_ID:
        return request_id
    if isinstance(value, Mapping):
        return {
            key: _substituted(item, request_id)
            for key, item in cast("Mapping[str, object]", value).items()
        }
    if isinstance(value, list):
        return [_substituted(item, request_id) for item in cast("list[object]", value)]
    return value


class FakeBroker:
    def __init__(
        self,
        path: Path,
        replies: Sequence[Sequence[Mapping[str, object]]],
        timeout: float,
    ) -> None:
        self._path = path
        self._replies = replies
        self._timeout = timeout
        self._listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._stopped = threading.Event()
        self._threads: list[threading.Thread] = []
        self._accepting = threading.Thread(target=self._accept, daemon=True)
        self.connections: list[list[bytes | str]] = []

    def __enter__(self) -> Self:
        self._listener.bind(str(self._path))
        self._listener.listen()
        self._listener.settimeout(ACCEPT_POLL_SECONDS)
        self._accepting.start()
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self._stopped.set()
        self._accepting.join()
        self._listener.close()
        for thread in self._threads:
            thread.join(self._timeout)

    def _accept(self) -> None:
        while not self._stopped.is_set():
            try:
                connection, _ = self._listener.accept()
            except TimeoutError:
                continue
            received: list[bytes | str] = []
            replies = self._replies if not self.connections else ()
            self.connections.append(received)
            thread = threading.Thread(
                target=self._converse,
                args=(connection, replies, received),
                daemon=True,
            )
            self._threads.append(thread)
            thread.start()

    def _converse(
        self,
        connection: socket.socket,
        replies: Sequence[Sequence[Mapping[str, object]]],
        received: list[bytes | str],
    ) -> None:
        with connection:
            connection.settimeout(self._timeout + 5)
            reader = FrameReader(connection)
            request_id: str | None = None
            try:
                for sent in replies:
                    payload = reader.read()
                    if payload is None:
                        return
                    received.append(payload)
                    request_id = _request_id(payload) or request_id
                    for reply in sent:
                        message = (
                            reply
                            if request_id is None
                            else _substituted(reply, request_id)
                        )
                        connection.sendall(
                            encode(cast("Mapping[str, object]", message))
                        )
                with contextlib.suppress(OSError):
                    connection.shutdown(socket.SHUT_WR)
                while (payload := reader.read()) is not None:
                    received.append(payload)
            except FrameError as error:
                received.append(f"invalid frame: {error}")
            except TimeoutError:
                received.append(
                    "the binary kept the connection open past the time limit"
                )
            except OSError as error:
                received.append(
                    f"connection failed: {error.strerror or type(error).__name__}"
                )
