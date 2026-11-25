from __future__ import annotations

import json
import math
import socket
import struct
from collections.abc import Mapping
from typing import Final

MAX_FRAME_BYTES: Final[int] = 64 * 1024 * 1024
LENGTH_PREFIX: Final = struct.Struct(">I")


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
    return message


def decode(frame: bytes) -> dict[str, object]:
    if len(frame) < LENGTH_PREFIX.size:
        raise FrameError("frame is shorter than its length prefix")
    (length,) = LENGTH_PREFIX.unpack_from(frame)
    if length > MAX_FRAME_BYTES:
        raise FrameError(f"declared length {length} exceeds the frame limit")
    if len(frame) != LENGTH_PREFIX.size + length:
        raise FrameError("length prefix does not match the payload")
    return decode_payload(frame[LENGTH_PREFIX.size :])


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
